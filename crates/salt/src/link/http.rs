//! The little HTTP/1.1 the link needs: one request per connection,
//! bodies with Content-Length, JSON in and out.
//!
//! Studio's HttpService, ureq and Python's urllib all send
//! Content-Length, so chunked bodies are refused rather than parsed.

use std::io::{BufRead, Read, Write};

/// Largest body accepted: a 20,000-triangle mesh with its texture is
/// well under this.
pub const MAX_BODY: usize = 64 << 20;
const MAX_LINE: usize = 16 << 10;
const MAX_HEADERS: usize = 100;

#[derive(Debug, Default)]
pub struct Request {
	pub method: String,
	pub path: String,
	pub headers: Vec<(String, String)>,
	pub body: Vec<u8>,
}

impl Request {
	/// The value of header `name`, compared case-insensitively.
	pub fn header(&self, name: &str) -> Option<&str> {
		self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
	}
}

#[derive(Debug, PartialEq)]
pub enum Error {
	/// The connection closed or failed before a request arrived.
	Closed,
	/// Answered with this status and message.
	Bad(u16, &'static str),
}

fn read_line(r: &mut impl BufRead) -> Result<String, Error> {
	let mut buf = Vec::new();
	let n = r.by_ref().take(MAX_LINE as u64 + 1).read_until(b'\n', &mut buf).map_err(|_| Error::Closed)?;
	if n == 0 {
		return Err(Error::Closed);
	}
	if buf.last() != Some(&b'\n') {
		return Err(Error::Bad(431, "line too long"));
	}
	buf.pop();
	if buf.last() == Some(&b'\r') {
		buf.pop();
	}
	String::from_utf8(buf).map_err(|_| Error::Bad(400, "not UTF-8"))
}

pub fn read_request(r: &mut impl BufRead) -> Result<Request, Error> {
	let line = read_line(r)?;
	let mut parts = line.split(' ');
	let (Some(method), Some(target), Some(version)) = (parts.next(), parts.next(), parts.next()) else {
		return Err(Error::Bad(400, "bad request line"));
	};
	if !version.starts_with("HTTP/1.") || parts.next().is_some() {
		return Err(Error::Bad(400, "bad request line"));
	}
	// No endpoint takes query parameters.
	let path = target.split_once('?').map_or(target, |(p, _)| p);
	let mut req = Request {
		method: method.to_owned(),
		path: path.to_owned(),
		..Default::default()
	};
	loop {
		let line = read_line(r)?;
		if line.is_empty() {
			break;
		}
		if req.headers.len() >= MAX_HEADERS {
			return Err(Error::Bad(431, "too many headers"));
		}
		let (k, v) = line.split_once(':').ok_or(Error::Bad(400, "bad header"))?;
		req.headers.push((k.trim().to_owned(), v.trim().to_owned()));
	}
	if req.header("transfer-encoding").is_some() {
		return Err(Error::Bad(411, "send Content-Length"));
	}
	let len = match req.header("content-length") {
		Some(v) => v.parse::<usize>().map_err(|_| Error::Bad(400, "bad Content-Length"))?,
		None => 0,
	};
	if len > MAX_BODY {
		return Err(Error::Bad(413, "body too large"));
	}
	req.body = vec![0; len];
	r.read_exact(&mut req.body).map_err(|_| Error::Closed)?;
	Ok(req)
}

fn reason(status: u16) -> &'static str {
	match status {
		200 => "OK",
		202 => "Accepted",
		400 => "Bad Request",
		403 => "Forbidden",
		404 => "Not Found",
		405 => "Method Not Allowed",
		409 => "Conflict",
		411 => "Length Required",
		413 => "Payload Too Large",
		431 => "Request Header Fields Too Large",
		503 => "Service Unavailable",
		504 => "Gateway Timeout",
		_ => "Error",
	}
}

pub fn write_response(w: &mut impl Write, status: u16, body: &[u8]) -> std::io::Result<()> {
	write!(
		w,
		"HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
		reason(status),
		body.len()
	)?;
	w.write_all(body)?;
	w.flush()
}

/// Compares secrets in time independent of where they differ.
pub fn same_secret(a: &str, b: &str) -> bool {
	let (a, b) = (a.as_bytes(), b.as_bytes());
	a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
	use super::*;

	fn parse(s: &[u8]) -> Result<Request, Error> {
		read_request(&mut std::io::BufReader::new(s))
	}

	#[test]
	fn request() {
		let r = parse(b"POST /call?a=1&b=two HTTP/1.1\r\nHost: 127.0.0.1:13470\r\nX-Salt-Token: t\r\ncontent-length: 4\r\n\r\nbodyEXTRA").unwrap();
		assert_eq!(r.method, "POST");
		assert_eq!(r.path, "/call");
		assert_eq!(r.header("x-salt-token"), Some("t"));
		assert_eq!(r.body, b"body");
		// Bare LF line endings work too.
		let r = parse(b"GET /status HTTP/1.0\nHost: x\n\n").unwrap();
		assert_eq!(r.path, "/status");
		assert!(r.body.is_empty());
	}

	#[test]
	fn bad_requests() {
		assert_eq!(parse(b"").unwrap_err(), Error::Closed);
		assert_eq!(parse(b"GET /\r\n\r\n").unwrap_err(), Error::Bad(400, "bad request line"));
		assert_eq!(parse(b"GET / SPDY/3\r\n\r\n").unwrap_err(), Error::Bad(400, "bad request line"));
		assert_eq!(parse(b"GET / HTTP/1.1\r\nNoColon\r\n\r\n").unwrap_err(), Error::Bad(400, "bad header"));
		assert_eq!(
			parse(b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n").unwrap_err(),
			Error::Bad(411, "send Content-Length")
		);
		assert_eq!(parse(b"POST / HTTP/1.1\r\nContent-Length: x\r\n\r\n").unwrap_err(), Error::Bad(400, "bad Content-Length"));
		let huge = format!("POST / HTTP/1.1\r\nContent-Length: {}\r\n\r\n", MAX_BODY + 1);
		assert_eq!(parse(huge.as_bytes()).unwrap_err(), Error::Bad(413, "body too large"));
		// A body shorter than announced is a dropped connection.
		assert_eq!(parse(b"POST / HTTP/1.1\r\nContent-Length: 10\r\n\r\nabc").unwrap_err(), Error::Closed);
		let long = format!("GET /{} HTTP/1.1\r\n\r\n", "a".repeat(MAX_LINE + 10));
		assert_eq!(parse(long.as_bytes()).unwrap_err(), Error::Bad(431, "line too long"));
		let many = format!("GET / HTTP/1.1\r\n{}\r\n", "A: b\r\n".repeat(MAX_HEADERS + 1));
		assert_eq!(parse(many.as_bytes()).unwrap_err(), Error::Bad(431, "too many headers"));
	}

	#[test]
	fn response() {
		let mut out = Vec::new();
		write_response(&mut out, 403, b"{}").unwrap();
		let s = String::from_utf8(out).unwrap();
		assert!(s.starts_with("HTTP/1.1 403 Forbidden\r\n"));
		assert!(s.contains("Content-Length: 2\r\n"));
		assert!(s.ends_with("\r\n\r\n{}"));
	}

	#[test]
	fn secrets() {
		assert!(same_secret("abc", "abc"));
		assert!(!same_secret("abc", "abd"));
		assert!(!same_secret("abc", "abcd"));
		assert!(!same_secret("", "a"));
	}
}
