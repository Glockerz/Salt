//! A tiny blocking HTTP/1.1 server: just enough to answer Studio's
//! requests. Each connection is handled on its own thread and closed
//! when the request is done (no keep-alive), which keeps the parser
//! trivial and is plenty for a local, single-client server.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;

/// A parsed request. Headers are stored with lowercased names.
pub struct Request {
	pub method: String,
	/// The path with its query string removed.
	pub path: String,
	/// The raw query string (without `?`), empty if none.
	pub query: String,
	pub headers: HashMap<String, String>,
	pub body: Vec<u8>,
}

impl Request {
	/// The value of query parameter `key`, percent-decoded.
	pub fn param(&self, key: &str) -> Option<String> {
		self.query.split('&').find_map(|p| {
			let (k, v) = p.split_once('=')?;
			(k == key).then(|| percent_decode(v))
		})
	}
}

/// A response to write back.
pub struct Response {
	pub status: u16,
	pub content_type: String,
	pub headers: Vec<(String, String)>,
	pub body: Vec<u8>,
}

impl Response {
	pub fn new(status: u16, content_type: &str, body: impl Into<Vec<u8>>) -> Response {
		Response {
			status,
			content_type: content_type.into(),
			headers: Vec::new(),
			body: body.into(),
		}
	}

	pub fn json(body: impl Into<Vec<u8>>) -> Response {
		Response::new(200, "application/json", body)
	}

	pub fn text(status: u16, body: &str) -> Response {
		Response::new(status, "text/plain; charset=utf-8", body.as_bytes().to_vec())
	}

	pub fn not_found() -> Response {
		Response::text(404, "Not Found")
	}

	pub fn status(status: u16) -> Response {
		Response::text(status, reason(status))
	}

	pub fn header(mut self, name: &str, value: &str) -> Response {
		self.headers.push((name.into(), value.into()));
		self
	}

	fn write_to(&self, w: &mut impl Write) -> std::io::Result<()> {
		let mut head = format!(
			"HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
			self.status,
			reason(self.status),
			self.content_type,
			self.body.len(),
		);
		for (n, v) in &self.headers {
			head.push_str(n);
			head.push_str(": ");
			head.push_str(v);
			head.push_str("\r\n");
		}
		head.push_str("\r\n");
		w.write_all(head.as_bytes())?;
		w.write_all(&self.body)?;
		w.flush()
	}
}

fn reason(status: u16) -> &'static str {
	match status {
		200 => "OK",
		307 => "Temporary Redirect",
		400 => "Bad Request",
		403 => "Forbidden",
		404 => "Not Found",
		429 => "Too Many Requests",
		500 => "Internal Server Error",
		_ => "OK",
	}
}

/// Reads a request from `stream`. Returns `Ok(None)` on a clean EOF
/// (the client opened a connection and closed it without a request).
pub fn read_request(stream: &TcpStream) -> std::io::Result<Option<Request>> {
	let mut r = BufReader::new(stream);
	let mut line = String::new();
	if r.read_line(&mut line)? == 0 {
		return Ok(None);
	}
	let mut parts = line.trim_end().split(' ');
	let method = parts.next().unwrap_or("").to_string();
	let target = parts.next().unwrap_or("/").to_string();
	if method.is_empty() {
		return Ok(None);
	}
	let (path, query) = match target.split_once('?') {
		Some((p, q)) => (p.to_string(), q.to_string()),
		None => (target, String::new()),
	};

	let mut headers = HashMap::new();
	loop {
		let mut h = String::new();
		if r.read_line(&mut h)? == 0 {
			break;
		}
		let h = h.trim_end();
		if h.is_empty() {
			break;
		}
		if let Some((n, v)) = h.split_once(':') {
			headers.insert(n.trim().to_ascii_lowercase(), v.trim().to_string());
		}
	}

	let len: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
	let mut body = vec![0u8; len];
	if len > 0 {
		r.read_exact(&mut body)?;
	}

	Ok(Some(Request { method, path, query, headers, body }))
}

/// Sends `resp` on `stream`. A broken pipe is ignored: Studio sometimes
/// drops a connection once it has what it needs.
pub fn write_response(mut stream: TcpStream, resp: &Response) {
	if let Err(e) = resp.write_to(&mut stream) {
		if e.kind() != std::io::ErrorKind::BrokenPipe {
			log::debug!("offline: writing response: {e}");
		}
	}
}

/// Percent-decodes a query value (`%XX` escapes and `+` for space).
pub fn percent_decode(s: &str) -> String {
	let b = s.as_bytes();
	let mut out = Vec::with_capacity(b.len());
	let mut i = 0;
	while i < b.len() {
		match b[i] {
			b'%' if i + 2 < b.len() => {
				let hex = |c: u8| match c {
					b'0'..=b'9' => Some(c - b'0'),
					b'a'..=b'f' => Some(c - b'a' + 10),
					b'A'..=b'F' => Some(c - b'A' + 10),
					_ => None,
				};
				match (hex(b[i + 1]), hex(b[i + 2])) {
					(Some(h), Some(l)) => {
						out.push(h << 4 | l);
						i += 3;
					}
					_ => {
						out.push(b'%');
						i += 1;
					}
				}
			}
			b'+' => {
				out.push(b' ');
				i += 1;
			}
			c => {
				out.push(c);
				i += 1;
			}
		}
	}
	String::from_utf8_lossy(&out).into_owned()
}
