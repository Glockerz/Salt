//! Boots the server on a loopback port and checks the routes Studio
//! depends on most, including that served URLs carry the server's port.

use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;

use rbxoffline::{Mode, Server};

/// A free loopback port.
fn free_port() -> u16 {
	TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port()
}

fn tmp_dir(tag: &str) -> PathBuf {
	let p = std::env::temp_dir().join(format!("rbxoffline-test-{tag}-{}", std::process::id()));
	let _ = std::fs::remove_dir_all(&p);
	p
}

/// Minimal HTTP GET/POST that returns (status, body) for a loopback
/// request, so the test needs no HTTP client dependency.
fn request(port: u16, method: &str, path: &str, body: &[u8]) -> (u16, Vec<u8>) {
	use std::io::{Read, Write};
	let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
	let head = format!(
		"{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
		body.len()
	);
	s.write_all(head.as_bytes()).unwrap();
	s.write_all(body).unwrap();
	let mut raw = Vec::new();
	s.read_to_end(&mut raw).unwrap();
	let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
	let header = String::from_utf8_lossy(&raw[..split]).to_string();
	let status: u16 = header.split_whitespace().nth(1).unwrap().parse().unwrap();
	(status, raw[split + 4..].to_vec())
}

#[test]
fn serves_core_routes() {
	let port = free_port();
	let dir = tmp_dir("core");
	let handle = Server::start(port, Mode::Regular, dir.clone(), None).unwrap();

	// Client settings come back as JSON.
	let (status, body) = request(port, "GET", "/v2/settings/application/PCStudioApp", b"");
	assert_eq!(status, 200);
	assert!(serde_json::from_slice::<serde_json::Value>(&body).is_ok());

	// The authenticated user is the offline stand-in.
	let (status, body) = request(port, "GET", "/v1/users/authenticated", b"");
	assert_eq!(status, 200);
	let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
	assert_eq!(v["name"], "Roblox");

	// The OpenID document's URLs carry this server's port.
	let (status, body) = request(port, "GET", "/oauth/.well-known/openid-configuration", b"");
	assert_eq!(status, 200);
	let text = String::from_utf8(body).unwrap();
	assert!(text.contains(&format!("http://localhost:{port}/oauth/v1/token")), "{text}");

	// The token endpoint mints an unsigned JWT and sets the cookie.
	let (status, body) = request(port, "POST", "/oauth/v1/token", b"");
	assert_eq!(status, 200);
	let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
	let token = v["access_token"].as_str().unwrap();
	assert_eq!(token.matches('.').count(), 2, "JWT has header.payload. form");

	// A missing asset in regular mode is a 404, not a hang.
	let (status, _) = request(port, "GET", "/ddl/123456", b"");
	assert_eq!(status, 404);

	handle.stop();
	let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn batch_regular_reports_cache() {
	let port = free_port();
	let dir = tmp_dir("batch");
	let handle = Server::start(port, Mode::Regular, dir.clone(), None).unwrap();

	// One cached asset, one missing.
	std::fs::write(dir.join("111"), b"meshbytes").unwrap();
	let req = r#"[{"assetId":111,"requestId":"a","assetType":"MeshPart"},
	              {"assetId":222,"requestId":"b","assetType":"MeshPart"}]"#;
	let (status, body) = request(port, "POST", "/v1/assets/batch", req.as_bytes());
	assert_eq!(status, 200);
	let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
	let a = v.as_array().unwrap();
	let got = |id: &str| a.iter().find(|e| e["requestId"] == id).unwrap();
	assert!(got("a")["location"].as_str().unwrap().ends_with("/ddl/111"));
	assert!(got("b")["location"].is_null());
	assert!(got("b")["errors"].is_array());

	handle.stop();
	let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn upload_round_trip() {
	let port = free_port();
	let dir = tmp_dir("upload");
	let handle = Server::start(port, Mode::Regular, dir.clone(), None).unwrap();

	let body = b"--B\r\nContent-Disposition: form-data; name=\"request\"\r\n\r\n{\"assetType\":\"Model\",\"displayName\":\"n\",\"creationContext\":{\"creator\":{\"userId\":1}}}\r\n--B\r\nContent-Disposition: form-data; name=\"fileContent\"\r\n\r\nHELLO\r\n--B--\r\n";
	// create_asset needs the multipart content-type; send it raw.
	use std::io::{Read, Write};
	let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
	let head = format!(
		"POST /assets/user-auth/v1/assets HTTP/1.1\r\nHost: localhost\r\nContent-Type: multipart/form-data; boundary=B\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
		body.len()
	);
	s.write_all(head.as_bytes()).unwrap();
	s.write_all(body).unwrap();
	let mut raw = Vec::new();
	s.read_to_end(&mut raw).unwrap();
	let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
	let v: serde_json::Value = serde_json::from_slice(&raw[split + 4..]).unwrap();
	let op = v["operationId"].as_str().unwrap().to_string();
	assert_eq!(v["done"], false);

	// Polling completes it and writes the uploaded bytes under its id.
	let (status, body) = request(port, "GET", &format!("/assets/user-auth/v1/operations/{op}"), b"");
	assert_eq!(status, 200);
	let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
	assert_eq!(v["done"], true);
	let asset_id = v["response"]["assetId"].as_str().unwrap();
	assert_eq!(std::fs::read(dir.join(asset_id)).unwrap(), b"HELLO");

	handle.stop();
	let _ = std::fs::remove_dir_all(&dir);
}
