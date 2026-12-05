//! Salt's Studio link: a local server that Salt's Studio plugin, AI
//! tools (through `salt mcp` and `salt studio`) and the Blender add-on
//! talk to.
//!
//! ```text
//!  salt mcp / salt studio ──POST /call──────┐
//!  Blender add-on ──/blender/config, /mesh──┼──► Link (in the Salt that runs Studio)
//!  SaltLink plugin ──POST /plugin/poll──────┘        │
//!        ▲  (long poll: results up, commands down)   ├─ Studio's log (output.rs)
//!        └───────────────────────────────────────────┘
//! ```
//!
//! The plugin can only make HTTP requests, and Studio limits how many,
//! so it long-polls: each request carries the results of the commands
//! it ran and waits for new ones. Mesh updates from Blender are
//! coalesced per object, so Studio always gets the newest state and
//! never a backlog.
//!
//! The server listens on 127.0.0.1 only. Every request needs the
//! pairing key (`X-Salt-Token`), and the Host header must name the
//! loopback address, which keeps web pages (DNS rebinding) out.

pub mod cli;
pub mod client;
pub mod http;
pub mod mesh;
pub mod output;
pub mod plugin;
pub mod screenshot;
pub mod tools;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::config;
use crate::dirs::DIRS;

/// A plugin that hasn't polled for this long is gone.
const POLLER_TIMEOUT: Duration = Duration::from_secs(40);
/// Longest a plugin poll is held open.
const MAX_WAIT: Duration = Duration::from_secs(20);
/// Blender counts as connected while it polled this recently.
const BLENDER_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CONNECTIONS: usize = 64;

pub type Reply = Result<Value, String>;
type Settings = Box<dyn Fn() -> config::Link + Send + Sync>;

struct Cmd {
	id: u64,
	/// "edit", "server" (a playtest's server) or "client".
	role: String,
	body: Value,
}

struct MeshJob {
	id: u64,
	key: String,
	commit: bool,
	body: Value,
}

struct Poller {
	role: String,
	place: String,
	version: String,
	last: Instant,
}

/// An AI tool's request for Blender to send meshes.
#[derive(Default)]
struct ImportRequest {
	/// Blender answered (with zero or more objects).
	answered: bool,
	/// Mesh commands sent for it, by command id.
	pending: Vec<u64>,
	results: Vec<Value>,
	errors: Vec<String>,
}

#[derive(Default)]
struct State {
	next_id: u64,
	queue: VecDeque<Cmd>,
	meshes: Vec<MeshJob>,
	waiters: HashMap<u64, Sender<Reply>>,
	pollers: HashMap<String, Poller>,
	/// Mesh command id -> (object key, request id).
	mesh_cmds: HashMap<u64, (String, Option<u64>)>,
	requests: HashMap<u64, ImportRequest>,
	blender_seen: Option<Instant>,
	blender_requests: VecDeque<Value>,
	/// The last result per Blender object, for status displays.
	mesh_status: BTreeMap<String, Value>,
	textures: HashMap<String, mesh::Texture>,
	/// Texture hash the plugin was last sent, per object.
	delivered_tex: HashMap<String, String>,
	/// Content hash -> uploaded asset id, so unchanged meshes aren't
	/// uploaded again.
	manifest: HashMap<String, u64>,
}

pub struct Link {
	settings: Settings,
	token: std::sync::RwLock<String>,
	port: u16,
	st: Mutex<State>,
	cv: Condvar,
	manifest_path: Option<PathBuf>,
	connections: AtomicUsize,
}

fn err(s: impl Into<String>) -> Value {
	json!({"ok": false, "error": s.into()})
}

impl Link {
	pub fn new(settings: Settings, token: String, port: u16, manifest_path: Option<PathBuf>) -> Arc<Link> {
		let manifest = manifest_path
			.as_ref()
			.and_then(|p| std::fs::read_to_string(p).ok())
			.and_then(|s| serde_json::from_str(&s).ok())
			.unwrap_or_default();
		Arc::new(Link {
			settings,
			token: std::sync::RwLock::new(token),
			port,
			st: Mutex::new(State {
				next_id: 1,
				manifest,
				..Default::default()
			}),
			cv: Condvar::new(),
			manifest_path,
			connections: AtomicUsize::new(0),
		})
	}

	/// Uses a new pairing key from now on.
	pub fn set_token(&self, token: String) {
		*self.token.write().unwrap() = token;
	}

	pub fn settings(&self) -> config::Link {
		(self.settings)()
	}

	fn live_poller(st: &State, role: &str) -> bool {
		st.pollers.values().any(|p| p.role == role && p.last.elapsed() < POLLER_TIMEOUT)
	}

	/// Runs a command in Studio and waits for its result.
	pub fn call_plugin(&self, role: &str, body: Value, timeout: Duration) -> Reply {
		// A playtest client can't make HTTP requests, so its commands go
		// to the playtest server's plugin, which passes them on.
		let (asked, role, body) = match role {
			"client" => ("client", "server", json!({"type": "relay_client", "cmd": body})),
			r => (r, r, body),
		};
		let (tx, rx) = channel();
		let id = {
			let mut st = self.st.lock().unwrap();
			if !Self::live_poller(&st, role) {
				return Err(match role {
					"edit" => "Salt's Studio plugin isn't connected. Open a place in Studio (the start page has no \
						place), and if Studio asks whether SaltLink may connect to 127.0.0.1, allow it. The plugin \
						comes with Salt's Studio Link setting and loads when Studio starts."
						.into(),
					_ => format!("No playtest {asked} is running, so there's nothing to send this to."),
				});
			}
			let id = st.next_id;
			st.next_id += 1;
			st.waiters.insert(id, tx);
			st.queue.push_back(Cmd {
				id,
				role: role.to_owned(),
				body,
			});
			id
		};
		self.cv.notify_all();
		match rx.recv_timeout(timeout) {
			Ok(r) => r,
			Err(_) => {
				let mut st = self.st.lock().unwrap();
				st.waiters.remove(&id);
				let undelivered = st.queue.iter().position(|c| c.id == id);
				if let Some(i) = undelivered {
					st.queue.remove(i);
				}
				Err(format!(
					"Studio didn't answer within {} s{}.",
					timeout.as_secs(),
					if undelivered.is_some() {
						"; the plugin stopped polling (Studio busy or closed)"
					} else {
						"; the command may still be running in Studio"
					}
				))
			}
		}
	}

	/// Queues a command without waiting for it.
	fn send(&self, st: &mut State, role: &str, body: Value) {
		let id = st.next_id;
		st.next_id += 1;
		st.queue.push_back(Cmd {
			id,
			role: role.to_owned(),
			body,
		});
	}

	/// Queues a converted mesh, replacing any older update of the same
	/// object Studio hasn't picked up yet. Returns the command id.
	fn queue_mesh(&self, st: &mut State, p: mesh::Prepared, mode: &str, commit: bool, request: Option<u64>) -> u64 {
		let id = st.next_id;
		st.next_id += 1;
		let mut body = p.cmd;
		body["mode"] = json!(mode);
		body["keep_position"] = json!(self.settings().keep_position);
		body["commit"] = json!(commit);
		if commit && let Some(asset) = st.manifest.get(&p.hash) {
			body["asset_id"] = json!(asset);
		}
		match p.texture {
			Some(Some(t)) => {
				st.textures.insert(p.key.clone(), t);
			}
			Some(None) => {
				st.textures.remove(&p.key);
				st.delivered_tex.remove(&p.key);
				body["tex_removed"] = json!(true);
			}
			None => {}
		}
		if let Some(i) = st.meshes.iter().position(|m| m.key == p.key && m.commit == commit) {
			let old = st.meshes.remove(i);
			// An AI tool waiting for the old one waits for this one.
			if let Some((_, Some(req))) = st.mesh_cmds.remove(&old.id) {
				if let Some(r) = st.requests.get_mut(&req) {
					r.pending.retain(|&c| c != old.id);
				}
				if request.is_none() {
					st.mesh_cmds.insert(id, (p.key.clone(), Some(req)));
					if let Some(r) = st.requests.get_mut(&req) {
						r.pending.push(id);
					}
				}
			}
		}
		if let Some(req) = request {
			if let Some(r) = st.requests.get_mut(&req) {
				r.pending.push(id);
			}
			st.mesh_cmds.insert(id, (p.key.clone(), Some(req)));
		} else {
			st.mesh_cmds.entry(id).or_insert((p.key.clone(), None));
		}
		st.meshes.push(MeshJob {
			id,
			key: p.key,
			commit,
			body,
		});
		id
	}

	fn take_commands(&self, st: &mut State, role: &str) -> Vec<Value> {
		let mut out = Vec::new();
		let mut rest = VecDeque::new();
		for c in st.queue.drain(..) {
			if c.role == role {
				let mut b = c.body;
				b["id"] = json!(c.id);
				out.push(b);
			} else {
				rest.push_back(c);
			}
		}
		st.queue = rest;
		if role == "edit" {
			for m in std::mem::take(&mut st.meshes) {
				let mut b = m.body;
				b["id"] = json!(m.id);
				if let Some(t) = st.textures.get(&m.key) {
					if st.delivered_tex.get(&m.key) != Some(&t.hash) {
						b["tex"] = json!({"hash": t.hash, "w": t.w, "h": t.h, "data": t.data});
						st.delivered_tex.insert(m.key.clone(), t.hash.clone());
					} else {
						b["tex"] = json!({"hash": t.hash});
					}
				}
				out.push(b);
			}
		}
		out
	}

	fn record_result(&self, st: &mut State, r: &Value) {
		let Some(id) = r["id"].as_u64() else { return };
		let ok = r["ok"].as_bool().unwrap_or(false);
		let reply = if ok {
			Ok(r.get("value").cloned().unwrap_or(Value::Null))
		} else {
			Err(r["error"].as_str().unwrap_or("failed in Studio").to_owned())
		};
		if let Some(tx) = st.waiters.remove(&id) {
			let _ = tx.send(reply.clone());
		}
		let Some((key, req)) = st.mesh_cmds.remove(&id) else { return };
		let v = r.get("value").cloned().unwrap_or(Value::Null);
		if v["need_texture"].as_bool() == Some(true) {
			st.delivered_tex.remove(&key);
		}
		if let (Some(asset), Some(hash)) = (v["asset_id"].as_u64(), v["hash"].as_str())
			&& st.manifest.insert(hash.to_owned(), asset) != Some(asset)
		{
			self.save_manifest(&st.manifest);
		}
		let status = match &reply {
			Ok(v) => json!({"ok": true, "result": v}),
			Err(e) => json!({"ok": false, "error": e}),
		};
		st.mesh_status.insert(key.clone(), status);
		if let Some(req) = req
			&& let Some(rq) = st.requests.get_mut(&req)
		{
			rq.pending.retain(|&c| c != id);
			match reply {
				Ok(v) => rq.results.push(v),
				Err(e) => rq.errors.push(format!("{key}: {e}")),
			}
		}
	}

	fn save_manifest(&self, m: &HashMap<String, u64>) {
		let Some(p) = &self.manifest_path else { return };
		let tmp = p.with_extension("json.tmp");
		let r = serde_json::to_vec_pretty(m)
			.map_err(std::io::Error::other)
			.and_then(|b| std::fs::write(&tmp, b))
			.and_then(|_| std::fs::rename(&tmp, p));
		if let Err(e) = r {
			log::warn!("Saving Blender asset list: {e}");
		}
	}

	/// A plugin poll: takes results, waits for commands.
	pub fn poll(&self, body: &Value) -> Value {
		let instance = body["instance"].as_str().unwrap_or("unknown").to_owned();
		let role = match body["role"].as_str() {
			Some(r @ ("edit" | "server" | "client")) => r.to_owned(),
			_ => "edit".to_owned(),
		};
		let wait = body["wait"].as_f64().map(Duration::from_secs_f64).unwrap_or(MAX_WAIT).min(MAX_WAIT);
		let mut st = self.st.lock().unwrap();
		if body["bye"].as_bool() == Some(true) {
			st.pollers.remove(&instance);
			return json!({"ok": true, "commands": []});
		}
		if !st.pollers.contains_key(&instance) {
			log::info!("Studio plugin connected role={role} place={}", body["place"]);
			// A new edit session has none of the textures sent before.
			if role == "edit" {
				st.delivered_tex.clear();
			}
		}
		st.pollers.insert(
			instance.clone(),
			Poller {
				role: role.clone(),
				place: body["place"].as_str().unwrap_or("").to_owned(),
				version: body["version"].as_str().unwrap_or("").to_owned(),
				last: Instant::now(),
			},
		);
		st.pollers.retain(|_, p| p.last.elapsed() < POLLER_TIMEOUT);
		if let Some(results) = body["results"].as_array() {
			for r in results {
				self.record_result(&mut st, r);
			}
			self.cv.notify_all();
		}
		let deadline = Instant::now() + wait;
		loop {
			let cmds = self.take_commands(&mut st, &role);
			if !cmds.is_empty() {
				return json!({"ok": true, "commands": cmds});
			}
			let now = Instant::now();
			if now >= deadline {
				break;
			}
			st = self.cv.wait_timeout(st, deadline - now).unwrap().0;
			if let Some(p) = st.pollers.get_mut(&instance) {
				p.last = Instant::now();
			}
		}
		json!({"ok": true, "commands": []})
	}

	/// Settings and pending requests for the Blender add-on.
	pub fn blender_config(&self) -> Value {
		let s = self.settings();
		let mut st = self.st.lock().unwrap();
		st.blender_seen = Some(Instant::now());
		let requests: Vec<Value> = st.blender_requests.drain(..).collect();
		json!({
			"ok": true,
			"enabled": s.enabled,
			"sync": s.effective_sync(),
			"mesh": s.blender_mesh,
			"scale": s.blender_scale,
			"textures": s.blender_textures,
			"studio": Self::live_poller(&st, "edit"),
			"requests": requests,
			"status": st.mesh_status,
		})
	}

	/// Meshes from the Blender add-on.
	pub fn blender_mesh(&self, body: &Value) -> (u16, Value) {
		let s = self.settings();
		let request = body["request"].as_u64();
		let reason = if request.is_some() { "manual" } else { body["reason"].as_str().unwrap_or("") };
		let mut st = self.st.lock().unwrap();
		st.blender_seen = Some(Instant::now());
		if !s.accepts(reason) {
			let msg = match s.effective_sync() {
				"off" => "Blender updates are off in Salt's settings.".to_owned(),
				sync => format!("Salt takes Blender updates {}, not this {reason} one.", sync_words(sync)),
			};
			if let Some(rq) = request.and_then(|r| st.requests.get_mut(&r)) {
				rq.answered = true;
				rq.errors.push(msg.clone());
				self.cv.notify_all();
			}
			return (409, json!({"ok": false, "error": msg, "sync": s.effective_sync()}));
		}
		let commit = body["commit"].as_bool().unwrap_or(false) || s.blender_mesh == "asset";
		let mut accepted = 0;
		let mut errors = Vec::new();
		for o in body["objects"].as_array().map(Vec::as_slice).unwrap_or_default() {
			match mesh::from_blender(o).and_then(|src| mesh::prepare(src, s.blender_scale)) {
				Ok(p) => {
					self.queue_mesh(&mut st, p, &s.blender_mesh, commit, request);
					accepted += 1;
				}
				Err(e) => {
					let name = o["name"].as_str().or(o["id"].as_str()).unwrap_or("object").to_owned();
					errors.push(format!("{name}: {e}"));
				}
			}
		}
		for key in body["removed"].as_array().map(Vec::as_slice).unwrap_or_default() {
			if let Some(k) = key.as_str() {
				st.meshes.retain(|m| m.key != k);
				st.textures.remove(k);
				st.delivered_tex.remove(k);
				st.mesh_status.remove(k);
				self.send(&mut st, "edit", json!({"type": "mesh_remove", "key": k}));
			}
		}
		if let Some(rq) = request.and_then(|r| st.requests.get_mut(&r)) {
			rq.answered = true;
			rq.errors.extend(errors.iter().cloned());
		}
		drop(st);
		self.cv.notify_all();
		(202, json!({"ok": true, "accepted": accepted, "errors": errors}))
	}

	/// Asks Blender for meshes and waits until Studio has them.
	pub fn import_from_blender(&self, objects: Option<Vec<String>>, commit: bool, timeout: Duration) -> Reply {
		let s = self.settings();
		if s.effective_sync() == "off" {
			return Err("Blender updates are off in Salt's settings (Studio Link → Blender Updates).".into());
		}
		let id = {
			let mut st = self.st.lock().unwrap();
			if !st.blender_seen.is_some_and(|t| t.elapsed() < BLENDER_TIMEOUT) {
				return Err("Blender isn't connected. Open Blender with the Salt Link add-on enabled \
					(Salt's settings → Studio Link → Save Blender Add-on)."
					.into());
			}
			if !Self::live_poller(&st, "edit") {
				return Err("Salt's Studio plugin isn't connected; open a place in Studio first.".into());
			}
			let id = st.next_id;
			st.next_id += 1;
			st.requests.insert(id, ImportRequest::default());
			st.blender_requests.push_back(json!({"id": id, "objects": objects, "commit": commit}));
			id
		};
		let deadline = Instant::now() + timeout;
		let mut st = self.st.lock().unwrap();
		loop {
			let done = st.requests.get(&id).is_some_and(|r| r.answered && r.pending.is_empty());
			if done || Instant::now() >= deadline {
				let r = st.requests.remove(&id).unwrap_or_default();
				st.blender_requests.retain(|q| q["id"] != id);
				if !done {
					return Err(if r.answered {
						format!("Studio didn't finish within {} s; {} meshes still pending.", timeout.as_secs(), r.pending.len())
					} else {
						"Blender didn't answer; is the Salt Link add-on connected?".into()
					});
				}
				if r.results.is_empty() && r.errors.is_empty() {
					return Err("No matching mesh objects in Blender.".into());
				}
				return Ok(json!({"imported": r.results, "errors": r.errors}));
			}
			st = self.cv.wait_timeout(st, deadline - Instant::now()).unwrap().0;
		}
	}

	/// Queues a mesh from a file (OBJ) and waits for Studio.
	pub fn import_mesh(&self, src: mesh::Source, scale: f64, commit: bool, timeout: Duration) -> Reply {
		let p = mesh::prepare(src, scale)?;
		let mode = if commit { "asset" } else { "editable" };
		let (tx, rx) = channel();
		let id = {
			let mut st = self.st.lock().unwrap();
			if !Self::live_poller(&st, "edit") {
				return Err("Salt's Studio plugin isn't connected; open a place in Studio first.".into());
			}
			let id = self.queue_mesh(&mut st, p, mode, commit, None);
			st.waiters.insert(id, tx);
			id
		};
		self.cv.notify_all();
		rx.recv_timeout(timeout).unwrap_or_else(|_| {
			self.st.lock().unwrap().waiters.remove(&id);
			Err(format!("Studio didn't finish the import within {} s.", timeout.as_secs()))
		})
	}

	pub fn status(&self) -> Value {
		let s = self.settings();
		let st = self.st.lock().unwrap();
		let plugins: Vec<Value> = st
			.pollers
			.iter()
			.filter(|(_, p)| p.last.elapsed() < POLLER_TIMEOUT)
			.map(|(i, p)| {
				json!({"instance": i, "role": p.role, "place": p.place, "version": p.version,
					"last_poll_ms": p.last.elapsed().as_millis() as u64})
			})
			.collect();
		json!({
			"salt": env!("CARGO_PKG_VERSION"),
			"enabled": s.enabled,
			"port": self.port,
			"studio_connected": Self::live_poller(&st, "edit"),
			"plugins": plugins,
			"keep_position": s.keep_position,
			"blender": {
				"connected": st.blender_seen.is_some_and(|t| t.elapsed() < BLENDER_TIMEOUT),
				"sync": s.effective_sync(),
				"mesh": s.blender_mesh,
				"scale": s.blender_scale,
				"textures": s.blender_textures,
				"objects": st.mesh_status,
			},
		})
	}

	/// Answers one HTTP request.
	pub fn handle(&self, req: &http::Request) -> (u16, Value) {
		let host_ok = match req.header("host") {
			Some(h) => {
				let h = h.to_ascii_lowercase();
				let port = self.port.to_string();
				let (name, p) = h.rsplit_once(':').unwrap_or((&h, &port));
				matches!(name, "127.0.0.1" | "localhost" | "[::1]") && p == port
			}
			None => false,
		};
		if !host_ok {
			return (403, err("bad Host"));
		}
		if !req.header("x-salt-token").is_some_and(|t| http::same_secret(t, &self.token.read().unwrap())) {
			return (403, err("wrong or missing pairing key (X-Salt-Token)"));
		}
		let route = (req.method.as_str(), req.path.as_str());
		if route == ("GET", "/status") {
			return (200, self.status());
		}
		if !self.settings().enabled {
			return (503, err("Studio Link is off in Salt's settings."));
		}
		let body = || -> Result<Value, (u16, Value)> {
			if req.body.is_empty() {
				return Ok(json!({}));
			}
			serde_json::from_slice(&req.body).map_err(|e| (400, err(format!("bad JSON: {e}"))))
		};
		match route {
			("POST", "/plugin/poll") => match body() {
				Ok(b) => (200, self.poll(&b)),
				Err(e) => e,
			},
			("POST", "/call") => match body() {
				Ok(b) => {
					let tool = b["tool"].as_str().unwrap_or("");
					let args = b.get("args").cloned().unwrap_or(json!({}));
					match tools::host_call(self, tool, &args) {
						Ok(v) => (200, json!({"ok": true, "value": v})),
						Err(e) => (200, err(e)),
					}
				}
				Err(e) => e,
			},
			("GET", "/blender/config") => (200, self.blender_config()),
			("POST", "/blender/mesh") => match body() {
				Ok(b) => self.blender_mesh(&b),
				Err(e) => e,
			},
			(_, "/status" | "/plugin/poll" | "/call" | "/blender/config" | "/blender/mesh") => {
				(405, err("method not allowed"))
			}
			_ => (404, err("no such endpoint")),
		}
	}

	fn connection(self: &Arc<Self>, stream: TcpStream) {
		let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
		let _ = stream.set_nodelay(true);
		let mut w = match stream.try_clone() {
			Ok(w) => w,
			Err(_) => return,
		};
		let mut r = BufReader::new(stream);
		let (status, body) = match http::read_request(&mut r) {
			Ok(req) => self.handle(&req),
			Err(http::Error::Closed) => return,
			Err(http::Error::Bad(code, msg)) => (code, err(msg)),
		};
		let _ = http::write_response(&mut w, status, body.to_string().as_bytes());
		let _ = w.flush();
	}

	/// Accepts connections on `listener` for the life of the process.
	pub fn run(self: &Arc<Self>, listener: TcpListener) {
		let link = self.clone();
		std::thread::Builder::new()
			.name("link".into())
			.spawn(move || {
				for stream in listener.incoming().flatten() {
					if link.connections.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
						link.connections.fetch_sub(1, Ordering::SeqCst);
						let mut s = stream;
						let _ = http::write_response(&mut s, 503, br#"{"ok":false,"error":"too many connections"}"#);
						continue;
					}
					let link = link.clone();
					std::thread::spawn(move || {
						link.connection(stream);
						link.connections.fetch_sub(1, Ordering::SeqCst);
					});
				}
			})
			.expect("spawn link");
	}
}

fn sync_words(sync: &str) -> &'static str {
	match sync {
		"live" => "live",
		"save" => "when Blender saves",
		"manual" => "only when asked",
		_ => "never",
	}
}

/// The pairing key, made on first use and kept in Salt's config
/// directory, where the bridge, the CLI and Blender can read it.
pub fn token() -> std::io::Result<String> {
	let path = token_path();
	if let Ok(t) = std::fs::read_to_string(&path) {
		let t = t.trim();
		if t.len() >= 32 && t.bytes().all(|b| b.is_ascii_hexdigit()) {
			return Ok(t.to_owned());
		}
	}
	new_token()
}

pub fn token_path() -> PathBuf {
	DIRS.config.join("link-token")
}

/// Replaces the pairing key; paired Blender add-ons need the new one.
pub fn new_token() -> std::io::Result<String> {
	use std::io::Read;
	use std::os::unix::fs::OpenOptionsExt;
	let mut bytes = [0u8; 16];
	std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
	let t: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
	std::fs::create_dir_all(&DIRS.config)?;
	let path = token_path();
	let tmp = path.with_extension("tmp");
	let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
	f.write_all(t.as_bytes())?;
	drop(f);
	std::fs::rename(tmp, path)?;
	Ok(t)
}

static LINK: OnceLock<Arc<Link>> = OnceLock::new();

/// The running link, if this process serves it.
pub fn running() -> Option<&'static Arc<Link>> {
	LINK.get()
}

/// Starts the link for this Salt instance, if enabled and not already
/// running. Settings are read live from `core`; the port only on start.
pub fn serve(core: Arc<crate::core::Core>) {
	let cfg = core.cfg().link;
	if !cfg.enabled || LINK.get().is_some() {
		return;
	}
	let token = match token() {
		Ok(t) => t,
		Err(e) => return log::error!("Studio link pairing key: {e}"),
	};
	let listener = match TcpListener::bind(("127.0.0.1", cfg.port)) {
		Ok(l) => l,
		Err(e) => return log::warn!("Studio link: port {} unavailable ({e}); another Salt may be serving it", cfg.port),
	};
	let weak = Arc::downgrade(&core);
	let link = Link::new(
		Box::new(move || weak.upgrade().map(|c| c.cfg().link).unwrap_or_default()),
		token,
		cfg.port,
		Some(DIRS.data.join("blender-assets.json")),
	);
	if LINK.set(link.clone()).is_err() {
		return;
	}
	link.run(listener);
	log::info!("Studio link listening on 127.0.0.1:{}", cfg.port);
}

/// `salt studio serve`: the link without Salt's UI or Studio, for
/// testing the plugin protocol and the Blender add-on.
pub fn serve_standalone(cfg: config::Link) -> std::io::Result<()> {
	let token = token()?;
	let listener = TcpListener::bind(("127.0.0.1", cfg.port))?;
	let port = cfg.port;
	let link = Link::new(Box::new(move || cfg.clone()), token, port, None);
	let _ = LINK.set(link.clone());
	link.run(listener);
	eprintln!("Studio link listening on 127.0.0.1:{port}; pairing key in {}", token_path().display());
	loop {
		std::thread::park();
	}
}

#[cfg(test)]
mod tests;
