//! The OAuth token endpoint. Studio exchanges a code for tokens here;
//! offline, there is no real user, so we mint an unsigned token (header
//! `alg: none`) for user id 1 ("Roblox"), exactly as studio-offline
//! does. Nothing verifies the signature because every service is local.

use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::http::Response;
use crate::payloads;

/// Fills in `token.json` with a freshly minted, unsigned access and id
/// token and returns it, plus the fake `.ROBLOSECURITY` cookie Studio
/// stores.
pub fn token(port: u16) -> Response {
	let now = unix_time();
	let kid = b64url(&random(16));
	let jti = format!("id.{}", hex(&random(20)));
	let aid = hex(&random(16));

	let header = json!({ "alg": "none", "kid": kid, "typ": "JWT" });
	let access = json!({
		"sub": "1",
		"aid": aid,
		"scope": "age:read credentials:read openid:read premium:read profile:read roles:read",
		"jti": jti,
		"nbf": now, "exp": now, "iat": now,
		"iss": "https://apis.roblox.com/oauth/",
		"aud": "1",
	});
	let id = json!({
		"sub": "1",
		"name": "Roblox",
		"nickname": "Roblox",
		"preferred_username": "Roblox",
		"created_at": now,
		"profile": "https://www.roblox.com/users/1/profile",
		"picture": format!("http://localhost:{port}/headshot"),
		"id": jti,
		"nonce": "id-roblox",
		"jti": jti,
		"nbf": now, "exp": now, "iat": now,
		"iss": "https://apis.roblox.com/oauth/",
		"aud": "1",
	});

	let jwt = |payload: &Value| format!("{}.{}.", b64url_json(&header), b64url_json(payload));

	let mut resp: Value = match serde_json::from_str(payloads::TOKEN) {
		Ok(v) => v,
		Err(_) => json!({ "token_type": "Bearer", "expires_in": 899 }),
	};
	resp["access_token"] = Value::String(jwt(&access));
	resp["id_token"] = Value::String(jwt(&id));

	let body = serde_json::to_vec(&resp).unwrap_or_default();
	Response::json(body).header(
		"Set-Cookie",
		".ROBLOSECURITY=_|WARNING:-DO-NOT-SHARE-THIS.--Sharing-this-will-allow-someone-to-log-in-as-you-and-to-steal-your-ROBUX-and-items.|offline; \
		 domain=localhost; expires=Tue, 16-Nov-2055 02:58:32 GMT; path=/; Secure; SameSite=Lax; HttpOnly",
	)
}

fn unix_time() -> u64 {
	SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.map(|d| d.as_secs())
		.unwrap_or(0)
}

/// Reads `n` random bytes. Falls back to a time-seeded sequence if
/// `/dev/urandom` cannot be read; these are opaque ids, not secrets.
fn random(n: usize) -> Vec<u8> {
	use std::io::Read;
	if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
		let mut buf = vec![0u8; n];
		if f.read_exact(&mut buf).is_ok() {
			return buf;
		}
	}
	let mut state = unix_time() ^ 0x9e3779b97f4a7c15;
	(0..n)
		.map(|_| {
			state ^= state << 13;
			state ^= state >> 7;
			state ^= state << 17;
			state as u8
		})
		.collect()
}

fn hex(bytes: &[u8]) -> String {
	let mut s = String::with_capacity(bytes.len() * 2);
	for b in bytes {
		s.push_str(&format!("{b:02x}"));
	}
	s
}

fn b64url_json(v: &Value) -> String {
	b64url(v.to_string().as_bytes())
}

/// URL-safe base64 without padding (RFC 4648 §5).
fn b64url(data: &[u8]) -> String {
	const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
	let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
	for chunk in data.chunks(3) {
		let b = [
			chunk[0],
			*chunk.get(1).unwrap_or(&0),
			*chunk.get(2).unwrap_or(&0),
		];
		let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
		let take = chunk.len() + 1;
		for i in 0..take {
			out.push(TABLE[(n >> (18 - 6 * i) & 0x3f) as usize] as char);
		}
	}
	out
}

#[cfg(test)]
mod tests {
	use super::b64url;

	#[test]
	fn base64url_no_pad() {
		assert_eq!(b64url(b""), "");
		assert_eq!(b64url(b"f"), "Zg");
		assert_eq!(b64url(b"fo"), "Zm8");
		assert_eq!(b64url(b"foo"), "Zm9v");
		assert_eq!(b64url(b"foob"), "Zm9vYg");
		assert_eq!(b64url(b"\xff\xff\xff"), "____");
		assert_eq!(b64url(b"\xfb\xff"), "-_8");
	}
}
