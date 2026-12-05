//! The link end to end over TCP, with a fake plugin and a fake Blender.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

use super::client::Client;
use super::*;

const TOKEN: &str = "0123456789abcdef0123456789abcdef";

struct Harness {
	link: Arc<Link>,
	settings: Arc<Mutex<config::Link>>,
	port: u16,
	client: Client,
}

fn harness() -> Harness {
	let listener = TcpListener::bind("127.0.0.1:0").unwrap();
	let port = listener.local_addr().unwrap().port();
	let settings = Arc::new(Mutex::new(config::Link::default()));
	let s = settings.clone();
	let link = Link::new(Box::new(move || s.lock().unwrap().clone()), TOKEN.into(), port, None);
	link.run(listener);
	Harness {
		link,
		settings,
		port,
		client: Client::new(port, TOKEN.into()),
	}
}

fn raw(port: u16, req: &str) -> (u16, Value) {
	let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
	s.write_all(req.as_bytes()).unwrap();
	let mut out = String::new();
	s.read_to_string(&mut out).unwrap();
	let status = out[9..12].parse().unwrap();
	let body = out.split_once("\r\n\r\n").unwrap().1;
	(status, serde_json::from_str(body).unwrap())
}

fn post(h: &Harness, path: &str, body: &Value) -> (u16, Value) {
	let b = body.to_string();
	raw(
		h.port,
		&format!(
			"POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-Salt-Token: {TOKEN}\r\nContent-Length: {}\r\n\r\n{b}",
			h.port,
			b.len()
		),
	)
}

/// One plugin poll: sends results, returns the commands.
fn poll(h: &Harness, instance: &str, role: &str, results: Vec<Value>, wait: f64) -> Vec<Value> {
	let (status, v) = post(
		h,
		"/plugin/poll",
		&json!({"instance": instance, "role": role, "place": "Test Place", "version": "t", "results": results, "wait": wait}),
	);
	assert_eq!(status, 200, "{v}");
	v["commands"].as_array().unwrap().clone()
}

fn tri(id: &str, z: f64) -> Value {
	json!({"id": id, "name": id, "positions": [0, 0, z, 1, 0, 0, 0, 1, 0], "triangles": [0, 1, 2]})
}

#[test]
fn auth_and_routes() {
	let h = harness();
	let p = h.port;
	let (s, _) = raw(p, &format!("GET /status HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nX-Salt-Token: {TOKEN}\r\n\r\n"));
	assert_eq!(s, 200);
	let (s, v) = raw(p, &format!("GET /status HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nX-Salt-Token: wrong\r\n\r\n"));
	assert_eq!(s, 403, "{v}");
	let (s, _) = raw(p, &format!("GET /status HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n\r\n"));
	assert_eq!(s, 403);
	// A web page reaching the port through DNS rebinding sends its own Host.
	let (s, v) = raw(p, &format!("GET /status HTTP/1.1\r\nHost: evil.example:{p}\r\nX-Salt-Token: {TOKEN}\r\n\r\n"));
	assert_eq!((s, v["error"].as_str()), (403, Some("bad Host")));
	let (s, _) = raw(p, &format!("GET /status HTTP/1.1\r\nHost: localhost:{}\r\nX-Salt-Token: {TOKEN}\r\n\r\n", p + 1));
	assert_eq!(s, 403, "another port");
	let (s, _) = raw(p, &format!("GET /status HTTP/1.1\r\nHost: localhost\r\nX-Salt-Token: {TOKEN}\r\n\r\n"));
	assert_eq!(s, 200, "no port is the default");
	let (s, _) = raw(p, &format!("GET /nope HTTP/1.1\r\nHost: localhost:{p}\r\nX-Salt-Token: {TOKEN}\r\n\r\n"));
	assert_eq!(s, 404);
	let (s, _) = raw(p, &format!("GET /call HTTP/1.1\r\nHost: localhost:{p}\r\nX-Salt-Token: {TOKEN}\r\n\r\n"));
	assert_eq!(s, 405);
	let (s, v) = post(&h, "/call", &json!(null));
	assert_eq!(s, 200);
	assert!(v["error"].as_str().unwrap().contains("unknown tool"));
	let (s, _) = raw(
		p,
		&format!("POST /call HTTP/1.1\r\nHost: localhost:{p}\r\nX-Salt-Token: {TOKEN}\r\nContent-Length: 3\r\n\r\n{{x}}"),
	);
	assert_eq!(s, 400);
	// Off in settings: everything but status is refused.
	h.settings.lock().unwrap().enabled = false;
	let (s, v) = post(&h, "/plugin/poll", &json!({}));
	assert_eq!(s, 503, "{v}");
	assert_eq!(h.client.status().unwrap()["enabled"], false);
}

#[test]
fn tool_calls_reach_the_plugin() {
	let h = harness();
	let e = h.client.call("salt_run", &json!({"code": "return 1"})).unwrap_err();
	assert!(e.contains("isn't connected"), "{e}");
	assert!(h.client.call("salt_run", &json!({})).unwrap_err().contains("code is required"));

	// Register the plugin, then answer one command.
	assert!(poll(&h, "p1", "edit", vec![], 0.0).is_empty());
	let c = Client::new(h.port, TOKEN.into());
	let caller = thread::spawn(move || c.call("salt_run", &json!({"code": "return 1 + 1"})));
	let cmds = poll(&h, "p1", "edit", vec![], 5.0);
	assert_eq!(cmds.len(), 1);
	assert_eq!(cmds[0]["type"], "run");
	assert_eq!(cmds[0]["code"], "return 1 + 1");
	let id = cmds[0]["id"].clone();
	// The result comes with the next poll.
	poll(&h, "p1", "edit", vec![json!({"id": id, "ok": true, "value": {"returned": 2}})], 0.0);
	assert_eq!(caller.join().unwrap().unwrap(), json!({"returned": 2}));

	// Errors from Studio come back as errors.
	let c = Client::new(h.port, TOKEN.into());
	let caller = thread::spawn(move || c.call("salt_query", &json!({"class": "Part", "limit": 3})));
	let cmds = poll(&h, "p1", "edit", vec![], 5.0);
	assert_eq!(cmds[0]["type"], "query");
	assert_eq!(cmds[0]["limit"], 3);
	poll(&h, "p1", "edit", vec![json!({"id": cmds[0]["id"], "ok": false, "error": "bad root"})], 0.0);
	assert_eq!(caller.join().unwrap().unwrap_err(), "bad root");

	// Server-side commands wait for a playtest server.
	let e = h.client.call("salt_playtest", &json!({"action": "stop"})).unwrap_err();
	assert!(e.contains("No playtest server"), "{e}");
	assert!(h.client.call("salt_playtest", &json!({"action": "pause"})).unwrap_err().contains("start or stop"));
	assert!(h.client.call("salt_run", &json!({"code": "x", "target": "moon"})).unwrap_err().contains("target"));
}

#[test]
fn roles_are_separate() {
	let h = harness();
	poll(&h, "edit1", "edit", vec![], 0.0);
	poll(&h, "srv1", "server", vec![], 0.0);
	let c = Client::new(h.port, TOKEN.into());
	let caller = thread::spawn(move || c.call("salt_playtest", &json!({"action": "stop"})));
	thread::sleep(Duration::from_millis(100));
	// The edit plugin doesn't get the server's command.
	assert!(poll(&h, "edit1", "edit", vec![], 0.2).is_empty());
	let cmds = poll(&h, "srv1", "server", vec![], 5.0);
	assert_eq!(cmds[0]["type"], "end_test");
	poll(&h, "srv1", "server", vec![json!({"id": cmds[0]["id"], "ok": true, "value": "ended"})], 0.0);
	assert_eq!(caller.join().unwrap().unwrap(), "ended");
}

#[test]
fn keep_position_setting_reaches_the_plugin() {
	let h = harness();
	poll(&h, "p1", "edit", vec![], 0.0);
	h.settings.lock().unwrap().keep_position = true;
	let (s, _) = post(&h, "/blender/mesh", &json!({"reason": "live", "objects": [tri("a", 1.0)]}));
	assert_eq!(s, 202);
	let cmds = poll(&h, "p1", "edit", vec![], 1.0);
	assert_eq!(cmds[0]["keep_position"], true);
}

#[test]
fn client_commands_go_through_the_server() {
	let h = harness();
	poll(&h, "edit1", "edit", vec![], 0.0);
	// Without a playtest the error still names the client.
	let e = h.client.call("salt_run", &json!({"code": "x", "target": "client"})).unwrap_err();
	assert!(e.contains("No playtest client"), "{e}");
	poll(&h, "srv1", "server", vec![], 0.0);
	let c = Client::new(h.port, TOKEN.into());
	let caller = thread::spawn(move || c.call("salt_run", &json!({"code": "return 1", "target": "client"})));
	let cmds = poll(&h, "srv1", "server", vec![], 5.0);
	assert_eq!(cmds[0]["type"], "relay_client");
	assert_eq!(cmds[0]["cmd"]["type"], "run");
	assert_eq!(cmds[0]["cmd"]["code"], "return 1");
	poll(&h, "srv1", "server", vec![json!({"id": cmds[0]["id"], "ok": true, "value": {"returned": 1}})], 0.0);
	assert_eq!(caller.join().unwrap().unwrap()["returned"], 1);
}

#[test]
fn unanswered_calls_time_out() {
	let h = harness();
	poll(&h, "p1", "edit", vec![], 0.0);
	// Not picked up: the command is withdrawn.
	let r = h.link.call_plugin("edit", json!({"type": "run"}), Duration::from_millis(200));
	assert!(r.unwrap_err().contains("stopped polling"));
	assert!(poll(&h, "p1", "edit", vec![], 0.0).is_empty(), "withdrawn commands aren't delivered");
	// Picked up but never answered.
	let link = h.link.clone();
	let t = thread::spawn(move || link.call_plugin("edit", json!({"type": "run"}), Duration::from_millis(500)));
	assert_eq!(poll(&h, "p1", "edit", vec![], 5.0).len(), 1);
	assert!(t.join().unwrap().unwrap_err().contains("may still be running"));
	// A late answer for it is ignored.
	poll(&h, "p1", "edit", vec![json!({"id": 999, "ok": true})], 0.0);
}

#[test]
fn long_poll_wakes_for_commands() {
	let h = harness();
	poll(&h, "p1", "edit", vec![], 0.0);
	let link = h.link.clone();
	let start = std::time::Instant::now();
	thread::spawn(move || {
		thread::sleep(Duration::from_millis(150));
		let _ = link.call_plugin("edit", json!({"type": "run"}), Duration::from_secs(2));
	});
	let cmds = poll(&h, "p1", "edit", vec![], 10.0);
	assert_eq!(cmds.len(), 1);
	assert!(start.elapsed() < Duration::from_secs(3), "woke when the command came");
}

#[test]
fn blender_sync_modes() {
	let h = harness();
	let send = |reason: &str| post(&h, "/blender/mesh", &json!({"reason": reason, "objects": [tri("a", 0.0)]})).0;
	assert_eq!(send("live"), 202);
	h.settings.lock().unwrap().blender_sync = "save".into();
	assert_eq!(send("live"), 409);
	assert_eq!(send("save"), 202);
	assert_eq!(send("manual"), 202);
	h.settings.lock().unwrap().blender_sync = "manual".into();
	assert_eq!(send("save"), 409);
	assert_eq!(send("manual"), 202);
	h.settings.lock().unwrap().blender_sync = "off".into();
	let (s, v) = post(&h, "/blender/mesh", &json!({"reason": "manual", "objects": [tri("a", 0.0)]}));
	assert_eq!(s, 409);
	assert!(v["error"].as_str().unwrap().contains("off"));
	// The add-on learns the mode from the config endpoint.
	let (s, v) = raw(h.port, &format!("GET /blender/config HTTP/1.1\r\nHost: localhost:{}\r\nX-Salt-Token: {TOKEN}\r\n\r\n", h.port));
	assert_eq!((s, v["sync"].as_str()), (200, Some("off")));
	// Asset meshes are never live.
	let mut st = h.settings.lock().unwrap();
	st.blender_sync = "live".into();
	st.blender_mesh = "asset".into();
	drop(st);
	assert_eq!(send("live"), 409);
	assert_eq!(send("save"), 202);
}

#[test]
fn live_updates_coalesce() {
	let h = harness();
	poll(&h, "p1", "edit", vec![], 0.0);
	for z in [1.0, 2.0, 3.0] {
		let (s, v) = post(&h, "/blender/mesh", &json!({"reason": "live", "objects": [tri("a", z), tri("b", -z)]}));
		assert_eq!((s, v["accepted"].as_u64()), (202, Some(2)), "{v}");
	}
	let cmds = poll(&h, "p1", "edit", vec![], 1.0);
	assert_eq!(cmds.len(), 2, "one per object, the newest");
	let a = cmds.iter().find(|c| c["key"] == "a").unwrap();
	assert_eq!(a["type"], "mesh");
	assert_eq!(a["mode"], "editable");
	assert_eq!(a["commit"], false);
	assert_eq!(a["keep_position"], false, "off by default");
	// The newest: z = 3 is the tallest of the three (Blender Z is Roblox Y).
	assert_eq!(a["size"][1], 3.0);
	// Bad objects are reported, good ones still go.
	let (_, v) = post(&h, "/blender/mesh", &json!({"reason": "live", "objects": [tri("c", 0.0), {"id": "d", "name": "Broken"}]}));
	assert_eq!(v["accepted"], 1);
	assert!(v["errors"][0].as_str().unwrap().starts_with("Broken: positions"));
}

#[test]
fn removal() {
	let h = harness();
	poll(&h, "p1", "edit", vec![], 0.0);
	post(&h, "/blender/mesh", &json!({"reason": "live", "objects": [tri("a", 1.0)]}));
	post(&h, "/blender/mesh", &json!({"reason": "live", "removed": ["a"]}));
	let cmds = poll(&h, "p1", "edit", vec![], 1.0);
	assert_eq!(cmds.len(), 1, "the pending update is dropped: {cmds:?}");
	assert_eq!(cmds[0], json!({"type": "mesh_remove", "key": "a", "id": cmds[0]["id"]}));
}

#[test]
fn textures_sent_once() {
	let h = harness();
	poll(&h, "p1", "edit", vec![], 0.0);
	let mut o = tri("a", 0.0);
	o["texture"] = json!({"w": 1, "h": 1, "data": "AAAAAA==", "hash": "t1"});
	post(&h, "/blender/mesh", &json!({"reason": "live", "objects": [o]}));
	let c = poll(&h, "p1", "edit", vec![], 1.0);
	assert_eq!(c[0]["tex"]["data"], "AAAAAA==");
	// Unchanged texture (not sent again by Blender): only its hash.
	post(&h, "/blender/mesh", &json!({"reason": "live", "objects": [tri("a", 1.0)]}));
	let c = poll(&h, "p1", "edit", vec![json!({"id": c[0]["id"], "ok": true, "value": {}})], 1.0);
	assert_eq!(c[0]["tex"], json!({"hash": "t1"}));
	// The plugin lost it: it asks, and gets the data next time.
	poll(&h, "p1", "edit", vec![json!({"id": c[0]["id"], "ok": true, "value": {"need_texture": true}})], 0.0);
	post(&h, "/blender/mesh", &json!({"reason": "live", "objects": [tri("a", 2.0)]}));
	let c = poll(&h, "p1", "edit", vec![], 1.0);
	assert_eq!(c[0]["tex"]["data"], "AAAAAA==");
	// Removed in Blender.
	let mut o = tri("a", 3.0);
	o["texture"] = Value::Null;
	post(&h, "/blender/mesh", &json!({"reason": "live", "objects": [o]}));
	let c = poll(&h, "p1", "edit", vec![], 1.0);
	assert_eq!(c[0]["tex_removed"], true);
	assert!(c[0].get("tex").is_none());
}

#[test]
fn commits_remember_assets() {
	let h = harness();
	poll(&h, "p1", "edit", vec![], 0.0);
	post(&h, "/blender/mesh", &json!({"reason": "live", "commit": true, "objects": [tri("a", 1.0)]}));
	let c = poll(&h, "p1", "edit", vec![], 1.0);
	assert_eq!(c[0]["commit"], true);
	assert!(c[0].get("asset_id").is_none());
	let hash = c[0]["hash"].clone();
	poll(&h, "p1", "edit", vec![json!({"id": c[0]["id"], "ok": true, "value": {"asset_id": 4242, "hash": hash}})], 0.0);
	// The same mesh again: no second upload.
	post(&h, "/blender/mesh", &json!({"reason": "live", "commit": true, "objects": [tri("a", 1.0)]}));
	let c = poll(&h, "p1", "edit", vec![], 1.0);
	assert_eq!(c[0]["asset_id"], 4242);
	// Asset mode always commits.
	h.settings.lock().unwrap().blender_mesh = "asset".into();
	post(&h, "/blender/mesh", &json!({"reason": "save", "objects": [tri("b", 1.0)]}));
	let c = poll(&h, "p1", "edit", vec![], 1.0);
	assert_eq!((c[0]["commit"].as_bool(), c[0]["mode"].as_str()), (Some(true), Some("asset")));
	// The status shows the last result per object.
	assert_eq!(h.client.status().unwrap()["blender"]["objects"]["a"]["ok"], true);
}

#[test]
fn import_from_blender_round_trip() {
	let h = harness();
	let e = h.client.call("salt_import_from_blender", &json!({})).unwrap_err();
	assert!(e.contains("Blender isn't connected"), "{e}");
	let config = |h: &Harness| {
		raw(h.port, &format!("GET /blender/config HTTP/1.1\r\nHost: localhost:{}\r\nX-Salt-Token: {TOKEN}\r\n\r\n", h.port)).1
	};
	config(&h);
	let e = h.client.call("salt_import_from_blender", &json!({})).unwrap_err();
	assert!(e.contains("plugin isn't connected"), "{e}");
	poll(&h, "p1", "edit", vec![], 0.0);

	let c = Client::new(h.port, TOKEN.into());
	let caller = thread::spawn(move || c.call("salt_import_from_blender", &json!({"objects": ["Cube"], "commit": false})));
	// Blender sees the request on its next config poll...
	let mut req = Value::Null;
	for _ in 0..50 {
		let v = config(&h);
		if let Some(r) = v["requests"].as_array().and_then(|a| a.first()) {
			req = r.clone();
			break;
		}
		thread::sleep(Duration::from_millis(20));
	}
	assert_eq!(req["objects"], json!(["Cube"]));
	// ...and answers, even in a mode that wouldn't take its live edits.
	h.settings.lock().unwrap().blender_sync = "manual".into();
	let (s, _) = post(&h, "/blender/mesh", &json!({"reason": "live", "request": req["id"], "objects": [tri("Cube", 1.0)]}));
	assert_eq!(s, 202);
	let cmds = poll(&h, "p1", "edit", vec![], 2.0);
	assert_eq!(cmds.len(), 1);
	poll(&h, "p1", "edit", vec![json!({"id": cmds[0]["id"], "ok": true, "value": {"name": "Cube", "path": "Workspace.Blender.Cube"}})], 0.0);
	let r = caller.join().unwrap().unwrap();
	assert_eq!(r["imported"][0]["path"], "Workspace.Blender.Cube");

	// Nothing selected in Blender.
	let c = Client::new(h.port, TOKEN.into());
	let caller = thread::spawn(move || c.call("salt_import_from_blender", &json!({})));
	let mut id = Value::Null;
	for _ in 0..50 {
		if let Some(r) = config(&h)["requests"].as_array().and_then(|a| a.first()) {
			id = r["id"].clone();
			break;
		}
		thread::sleep(Duration::from_millis(20));
	}
	post(&h, "/blender/mesh", &json!({"request": id, "objects": []}));
	assert!(caller.join().unwrap().unwrap_err().contains("No matching"));

	// Off: refused before asking Blender.
	h.settings.lock().unwrap().blender_sync = "off".into();
	assert!(h.client.call("salt_import_from_blender", &json!({})).unwrap_err().contains("off"));
}

#[test]
fn import_obj_file() {
	let h = harness();
	let dir = std::env::temp_dir().join(format!("salt-obj-{}", std::process::id()));
	std::fs::create_dir_all(&dir).unwrap();
	let path = dir.join("Rock.obj");
	std::fs::write(&path, "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n").unwrap();
	poll(&h, "p1", "edit", vec![], 0.0);
	let c = Client::new(h.port, TOKEN.into());
	let p = path.display().to_string();
	let caller = thread::spawn(move || c.call("salt_import_file", &json!({"path": p})));
	let cmds = poll(&h, "p1", "edit", vec![], 5.0);
	assert_eq!(cmds[0]["name"], "Rock");
	assert_eq!(cmds[0]["mode"], "editable");
	poll(&h, "p1", "edit", vec![json!({"id": cmds[0]["id"], "ok": true, "value": {"path": "Workspace.Blender.Rock"}})], 0.0);
	assert_eq!(caller.join().unwrap().unwrap()["path"], "Workspace.Blender.Rock");
	assert!(h.client.call("salt_import_file", &json!({"path": "/x/y.fbx"})).unwrap_err().contains(".obj"));
	assert!(h.client.call("salt_import_file", &json!({"path": "/nonexistent/a.obj"})).unwrap_err().contains("/nonexistent/a.obj"));
	let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn output_tool() {
	let h = harness();
	output::push_line("2026-01-01T00:00:00Z,1,2,6 [FLog::Output] link-test-marker");
	let v = h.client.call("salt_output", &json!({"contains": "link-test-marker"})).unwrap();
	assert_eq!(v["entries"][0]["text"], "link-test-marker");
	assert!(h.client.call("salt_output", &json!({"level": "loud"})).is_err());
}

#[test]
fn status_lists_plugins() {
	let h = harness();
	poll(&h, "p1", "edit", vec![], 0.0);
	let s = h.client.status().unwrap();
	assert_eq!(s["studio_connected"], true);
	assert_eq!(s["plugins"][0]["place"], "Test Place");
	// A plugin that says goodbye is gone at once.
	post(&h, "/plugin/poll", &json!({"instance": "p1", "bye": true}));
	assert_eq!(h.client.status().unwrap()["studio_connected"], false);
}
