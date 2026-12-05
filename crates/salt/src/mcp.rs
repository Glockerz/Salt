//! `salt mcp`: a stdio MCP server that bridges to Roblox Studio's
//! StudioMCP.exe running under Salt's Wine.
//!
//! Running StudioMCP.exe directly from an MCP client's wrapper had two
//! problems under Flatpak:
//!
//! - If Studio wasn't running yet, the wrapper's Wine started the
//!   prefix's wineserver inside the wrapper's own sandbox. Studio then
//!   attached to it, and when the client restarted the server (`/mcp`
//!   reconnect), the sandbox and the wineserver with it were torn down,
//!   leaving Studio hung.
//! - The wrapper had to hardcode the Wine build and Studio version paths.
//!
//! This bridge never runs Wine. Until Studio is running under Salt it
//! answers the MCP handshake on its own with an empty tool list; once
//! Studio is up it asks the Salt instance hosting Wine to start
//! StudioMCP.exe there (see winehost.rs for why it must run there),
//! replays the handshake, proxies everything, and tells the client the
//! tool list changed. When Studio exits it goes back to waiting, so the
//! client never needs to reconnect.
//!
//! Salt's own tools (link/tools.rs, named salt_*) are offered next to
//! Studio's whenever the Salt running Studio serves its Studio Link:
//! they are added to Studio's tool list, and calls to them go to that
//! Salt instead of StudioMCP.

/// Sent to MCP clients on connect: how to use the tools, in brief. The
/// full guide is docs/studio-link.md (`salt studio guide`).
const INSTRUCTIONS: &str = "\
Roblox Studio tools appear once Studio is running under Salt; Studio's own tools and Salt's \
salt_* tools are listed together.

Using the salt_* tools:
- Start with salt_status. studio_connected true with an \"edit\" plugin means a place is open \
and ready. If not, ask the user to open a place in Studio and check Plugins > Manage Plugins \
for SaltLink; Salt installs it when Studio starts.
- Find instances with salt_query and change them with salt_apply (batched, one undo step, all \
or nothing). Use salt_run for anything else in Luau; return a value to see it.
- Paths are dotted from game: Workspace.Map.Door.
- Check visual changes with salt_screenshot; read prints and errors with salt_output (pass \
next_since back as since).
- Playtests: salt_playtest start (play has a client, run doesn't), then salt_run with target \
server or client, then salt_playtest stop. Changes made during a playtest are discarded.
- Mesh imports are previews that aren't saved with the place unless commit is true, which \
uploads an asset to the user's account: ask before committing.
- Nothing is saved or published until the user saves. The full guide: `salt studio guide`.";

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::link::{client::Client, tools};
use crate::winehost::{self, Remote};

const INIT_ID: &str = "salt-bridge-init";

enum Event {
	Client(String),
	ClientEof,
	Child(u64, String),
	ChildExit(u64),
	/// A finished salt_* tool call, as a JSON-RPC line.
	SaltReply(String),
	/// Whether Salt's Studio Link answers.
	SaltAvailable(bool),
	Tick,
}

struct Bridge {
	out: std::io::Stdout,
	tx: Sender<Event>,
	/// The client's initialize request, replayed to StudioMCP.
	init: Option<Value>,
	initialized: bool,
	child: Option<(u64, Remote)>,
	generation: u64,
	/// Waiting for StudioMCP's answer to the replayed initialize.
	handshaking: bool,
	pending: Vec<String>,
	next_check: Instant,
	/// Salt's tools are offered.
	salt: bool,
	salt_checking: bool,
	next_salt_check: Instant,
	/// tools/list requests forwarded to StudioMCP whose answers get
	/// Salt's tools added.
	list_ids: HashSet<String>,
}

impl Bridge {
	fn send(&mut self, v: &Value) {
		let mut line = v.to_string();
		line.push('\n');
		let _ = self.out.write_all(line.as_bytes());
		let _ = self.out.flush();
	}

	fn send_raw(&mut self, line: &str) {
		let _ = self.out.write_all(line.as_bytes());
		let _ = self.out.write_all(b"\n");
		let _ = self.out.flush();
	}

	fn to_child(&mut self, line: &str) -> bool {
		if let Some((_, Remote { stdin, .. })) = &mut self.child {
			return stdin.write_all(line.as_bytes()).and_then(|_| stdin.write_all(b"\n")).and_then(|_| stdin.flush()).is_ok();
		}
		false
	}

	fn salt_tools(&self) -> Vec<Value> {
		if self.salt { tools::definitions().as_array().cloned().unwrap_or_default() } else { Vec::new() }
	}

	/// Handles a salt_* tools/call on a thread; the answer comes back as
	/// an event.
	fn salt_call(&self, msg: &Value) {
		let id = msg["id"].clone();
		let name = msg["params"]["name"].as_str().unwrap_or("").to_owned();
		let args = msg["params"]["arguments"].clone();
		let tx = self.tx.clone();
		std::thread::spawn(move || {
			let result = Client::from_config().and_then(|c| c.call(&name, &args));
			let content = tools::mcp_content(&name, result);
			let line = json!({"jsonrpc": "2.0", "id": id, "result": content}).to_string();
			let _ = tx.send(Event::SaltReply(line));
		});
	}

	fn is_salt_call(msg: &Value) -> bool {
		msg["method"] == "tools/call" && msg["params"]["name"].as_str().is_some_and(|n| n.starts_with(tools::PREFIX))
	}

	fn check_salt(&mut self) {
		if self.salt_checking || Instant::now() < self.next_salt_check {
			return;
		}
		self.salt_checking = true;
		self.next_salt_check = Instant::now() + Duration::from_secs(3);
		let tx = self.tx.clone();
		std::thread::spawn(move || {
			let up = Client::from_config().and_then(|c| c.status()).is_ok_and(|s| s["enabled"] == true);
			let _ = tx.send(Event::SaltAvailable(up));
		});
	}

	fn on_salt_available(&mut self, up: bool) {
		self.salt_checking = false;
		if up != self.salt {
			log::info!("Salt Studio Link {}", if up { "available" } else { "gone" });
			self.salt = up;
			self.tools_changed();
		}
	}

	fn tools_changed(&mut self) {
		if self.initialized {
			self.send(&json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"}));
		}
	}

	/// Answers client messages while Studio isn't available.
	fn answer_offline(&mut self, msg: &Value) {
		let Some(id) = msg.get("id").cloned() else {
			if msg["method"] == "notifications/initialized" {
				self.initialized = true;
			}
			return;
		};
		let result = match msg["method"].as_str().unwrap_or("") {
			"initialize" => {
				self.init = Some(msg.clone());
				let version = msg["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18");
				json!({
					"protocolVersion": version,
					"capabilities": {"tools": {"listChanged": true}},
					"serverInfo": {"name": "Roblox Studio (Salt bridge)", "version": env!("CARGO_PKG_VERSION")},
					"instructions": INSTRUCTIONS,
				})
			}
			"ping" => json!({}),
			"tools/list" => json!({"tools": self.salt_tools()}),
			"resources/list" => json!({"resources": []}),
			"prompts/list" => json!({"prompts": []}),
			_ => {
				self.send(&json!({"jsonrpc": "2.0", "id": id, "error": {
					"code": -32000,
					"message": "Roblox Studio is not running under Salt yet. Open Studio; its tools will appear automatically.",
				}}));
				return;
			}
		};
		self.send(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
	}

	fn on_client(&mut self, line: String) {
		let Ok(msg) = serde_json::from_str::<Value>(&line) else {
			// Not ours to judge; StudioMCP answers parse errors itself.
			if self.child.is_some() && !self.handshaking {
				self.to_child(&line);
			}
			return;
		};
		if Self::is_salt_call(&msg) && msg.get("id").is_some() {
			self.salt_call(&msg);
			return;
		}
		if self.child.is_some() && !self.handshaking {
			// Only the first page of Studio's tools gets Salt's added.
			if msg["method"] == "tools/list" && msg["params"]["cursor"].is_null() {
				self.list_ids.insert(msg["id"].to_string());
			}
			if !self.to_child(&line) {
				log::warn!("StudioMCP stdin closed");
			}
			return;
		}
		if self.handshaking {
			// Requests arriving mid-handshake are forwarded after it.
			if msg["method"] == "notifications/initialized" {
				self.initialized = true;
			} else {
				self.pending.push(line);
			}
			return;
		}
		self.answer_offline(&msg);
	}

	fn on_child(&mut self, generation: u64, line: String) {
		if self.child.as_ref().map(|c| c.0) != Some(generation) {
			return;
		}
		if self.handshaking {
			let Ok(msg) = serde_json::from_str::<Value>(&line) else {
				return;
			};
			if msg["id"] == INIT_ID {
				self.handshaking = false;
				log::info!("StudioMCP ready: {}", msg["result"]["serverInfo"]);
				self.to_child(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string());
				for p in std::mem::take(&mut self.pending) {
					self.to_child(&p);
				}
				self.tools_changed();
			}
			return;
		}
		if !self.list_ids.is_empty()
			&& let Ok(mut msg) = serde_json::from_str::<Value>(&line)
			&& self.list_ids.remove(&msg["id"].to_string())
		{
			if let Some(list) = msg["result"]["tools"].as_array_mut() {
				list.retain(|t| !t["name"].as_str().is_some_and(|n| n.starts_with(tools::PREFIX)));
				list.extend(self.salt_tools());
			}
			self.send(&msg);
			return;
		}
		self.send_raw(&line);
	}

	fn on_child_exit(&mut self, generation: u64) {
		if self.child.as_ref().map(|c| c.0) != Some(generation) {
			return;
		}
		self.child = None;
		log::warn!("StudioMCP exited; waiting for Studio");
		self.handshaking = false;
		// Lists StudioMCP will never answer.
		self.list_ids.clear();
		// Requests sent to the dead server get no answer otherwise.
		for p in std::mem::take(&mut self.pending) {
			if let Ok(msg) = serde_json::from_str::<Value>(&p) {
				self.answer_offline(&msg);
			}
		}
		self.tools_changed();
		self.next_check = Instant::now() + Duration::from_secs(3);
	}

	fn try_start(&mut self) {
		if self.child.is_some() || Instant::now() < self.next_check {
			return;
		}
		self.next_check = Instant::now() + Duration::from_secs(1);
		let remote = match winehost::request() {
			Ok(Some(r)) => r,
			Ok(None) => return,
			Err(e) => {
				log::warn!("Starting StudioMCP failed: {e}");
				self.next_check = Instant::now() + Duration::from_secs(5);
				return;
			}
		};
		log::info!("Studio is running; connected to StudioMCP");
		self.generation += 1;
		let generation = self.generation;
		let stdout = match remote.stdout.try_clone() {
			Ok(f) => f,
			Err(e) => return log::error!("StudioMCP stdout: {e}"),
		};
		let tx = self.tx.clone();
		std::thread::spawn(move || {
			for line in BufReader::new(stdout).lines() {
				match line {
					Ok(l) if !l.trim().is_empty() => {
						if tx.send(Event::Child(generation, l)).is_err() {
							return;
						}
					}
					Ok(_) => {}
					Err(_) => break,
				}
			}
			let _ = tx.send(Event::ChildExit(generation));
		});
		let host_gone = match remote.host_gone() {
			Ok(f) => f,
			Err(e) => return log::error!("Salt connection: {e}"),
		};
		let tx = self.tx.clone();
		std::thread::spawn(move || {
			host_gone();
			let _ = tx.send(Event::ChildExit(generation));
		});
		self.child = Some((generation, remote));

		// Before the client initialized, it talks to StudioMCP directly.
		if let Some(mut init) = self.init.clone() {
			init["id"] = json!(INIT_ID);
			self.handshaking = true;
			self.to_child(&init.to_string());
		}
	}

	fn shutdown(&mut self) {
		// Closing stdin ends StudioMCP; closing the socket makes Salt
		// kill it if it doesn't.
		self.child = None;
	}
}

pub fn run() -> std::process::ExitCode {
	crate::logging::init_stderr_only();

	let (tx, rx) = channel();
	{
		let tx = tx.clone();
		std::thread::spawn(move || {
			let stdin = std::io::stdin();
			for line in stdin.lock().lines() {
				match line {
					Ok(l) if !l.trim().is_empty() => {
						if tx.send(Event::Client(l)).is_err() {
							return;
						}
					}
					Ok(_) => {}
					Err(_) => break,
				}
			}
			let _ = tx.send(Event::ClientEof);
		});
	}
	{
		let tx = tx.clone();
		std::thread::spawn(move || {
			while tx.send(Event::Tick).is_ok() {
				std::thread::sleep(Duration::from_millis(500));
			}
		});
	}

	let mut b = Bridge {
		out: std::io::stdout(),
		tx,
		init: None,
		initialized: false,
		child: None,
		generation: 0,
		handshaking: false,
		pending: Vec::new(),
		next_check: Instant::now(),
		salt: false,
		salt_checking: false,
		next_salt_check: Instant::now(),
		list_ids: HashSet::new(),
	};
	// Know about Salt's tools before the client first asks for the list.
	b.salt = Client::from_config().and_then(|c| c.status()).is_ok_and(|s| s["enabled"] == true);
	log::info!("Salt MCP bridge started; waiting for Studio via {}", winehost::socket_path().display());
	b.try_start();

	for ev in rx {
		match ev {
			Event::Client(l) => b.on_client(l),
			Event::ClientEof => break,
			Event::Child(g, l) => b.on_child(g, l),
			Event::ChildExit(g) => b.on_child_exit(g),
			Event::SaltReply(l) => b.send_raw(&l),
			Event::SaltAvailable(up) => b.on_salt_available(up),
			Event::Tick => {
				b.try_start();
				b.check_salt();
			}
		}
	}
	b.shutdown();
	std::process::ExitCode::SUCCESS
}
