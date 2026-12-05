//! Talking to the link from another process: `salt mcp` and
//! `salt studio`.

use std::time::Duration;

use serde_json::{Value, json};

use super::Reply;

pub struct Client {
	base: String,
	token: String,
	agent: ureq::Agent,
}

fn agent(timeout: Duration) -> ureq::Agent {
	ureq::Agent::config_builder()
		.timeout_global(Some(timeout))
		.http_status_as_error(false)
		// A proxy from the environment must not see local traffic.
		.proxy(None)
		.build()
		.into()
}

impl Client {
	pub fn new(port: u16, token: String) -> Client {
		Client {
			base: format!("http://127.0.0.1:{port}"),
			token,
			agent: agent(Duration::from_secs(330)),
		}
	}

	/// A client for the configured link, or why there is none.
	pub fn from_config() -> Result<Client, String> {
		let cfg = crate::config::Config::load().map_err(|e| format!("Salt's settings: {e}"))?;
		if !cfg.link.enabled {
			return Err("Studio Link is off in Salt's settings.".into());
		}
		let token = std::fs::read_to_string(super::token_path())
			.map(|t| t.trim().to_owned())
			.map_err(|_| "Salt hasn't run with Studio Link yet; start Salt (or Studio through Salt) first.".to_owned())?;
		Ok(Client::new(cfg.link.port, token))
	}

	fn request(&self, method: &str, path: &str, body: Option<&Value>, timeout: Option<Duration>) -> Result<(u16, Value), String> {
		let url = format!("{}{path}", self.base);
		let short;
		let agent = match timeout {
			Some(t) => {
				short = agent(t);
				&short
			}
			None => &self.agent,
		};
		let resp = match (method, body) {
			("GET", _) => agent.get(&url).header("X-Salt-Token", &self.token).call(),
			(_, b) => agent
				.post(&url)
				.header("X-Salt-Token", &self.token)
				.send_json(b.cloned().unwrap_or(json!({}))),
		};
		let mut resp = resp.map_err(|e| match e {
			ureq::Error::Io(ref io) if io.kind() == std::io::ErrorKind::ConnectionRefused => {
				"Salt isn't running with Studio Link (nothing listens on its port). Open Studio through Salt.".to_owned()
			}
			ureq::Error::ConnectionFailed => {
				"Salt isn't running with Studio Link (nothing listens on its port). Open Studio through Salt.".to_owned()
			}
			e => format!("Studio Link: {e}"),
		})?;
		let status = resp.status().as_u16();
		let v: Value = resp
			.body_mut()
			.with_config()
			.limit(super::http::MAX_BODY as u64)
			.read_json()
			.map_err(|e| format!("Studio Link: bad reply: {e}"))?;
		Ok((status, v))
	}

	pub fn status(&self) -> Result<Value, String> {
		match self.request("GET", "/status", None, Some(Duration::from_secs(3)))? {
			(200, v) => Ok(v),
			(_, v) => Err(v["error"].as_str().unwrap_or("Studio Link refused").to_owned()),
		}
	}

	/// Runs a tool in the hosting Salt.
	pub fn call(&self, tool: &str, args: &Value) -> Reply {
		let (_, v) = self.request("POST", "/call", Some(&json!({"tool": tool, "args": args})), None)?;
		if v["ok"].as_bool() == Some(true) {
			Ok(v.get("value").cloned().unwrap_or(Value::Null))
		} else {
			Err(v["error"].as_str().unwrap_or("Studio Link refused the call").to_owned())
		}
	}
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64(data: &[u8]) -> String {
	let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
	for c in data.chunks(3) {
		let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
		out.push(B64[(n >> 18) as usize & 63] as char);
		out.push(B64[(n >> 12) as usize & 63] as char);
		out.push(if c.len() > 1 { B64[(n >> 6) as usize & 63] as char } else { '=' });
		out.push(if c.len() > 2 { B64[n as usize & 63] as char } else { '=' });
	}
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn base64_vectors() {
		for (i, o) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("foobar", "Zm9vYmFy")] {
			assert_eq!(base64(i.as_bytes()), o);
		}
		assert_eq!(base64(&[0xff, 0xfe, 0xfd]), "//79");
	}
}
