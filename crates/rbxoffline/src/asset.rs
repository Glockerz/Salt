//! Asset delivery and upload: the three modes ([`Mode`]), the batch
//! endpoint, and the `CreateAssetAsync` upload flow.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::http::{Request, Response};
use crate::{md5, Mode, Operation, Server};

const UPSTREAM: &str = "https://assetdelivery.roblox.com";

/// A `ureq` agent that returns non-2xx responses instead of erroring,
/// so the handlers can inspect 403/429 like the original server does.
fn agent() -> &'static ureq::Agent {
	static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
	AGENT.get_or_init(|| {
		ureq::Agent::config_builder()
			.http_status_as_error(false)
			.user_agent("RobloxStudio/WinInet")
			.build()
			.into()
	})
}

#[derive(Deserialize, Serialize, Clone)]
#[allow(non_snake_case)]
struct BatchRequestEntry {
	assetId: i64,
	requestId: String,
	assetType: String,
	#[serde(default)]
	contentRepresentationPriorityList: Option<Value>,
}

#[derive(Deserialize, Serialize, Clone)]
#[allow(non_snake_case)]
struct BatchResponseEntry {
	#[serde(skip_serializing_if = "Option::is_none")]
	location: Option<String>,
	requestId: String,
	isArchived: bool,
	assetTypeId: i64,
	#[serde(skip_serializing_if = "Option::is_none")]
	errors: Option<Value>,
	#[serde(skip_serializing_if = "Option::is_none")]
	contentRepresentationSpecifier: Option<Value>,
	#[serde(skip_serializing_if = "Option::is_none")]
	assetMetadatas: Option<Value>,
	#[serde(default)]
	isRecordable: bool,
}

impl Server {
	/// The cache file name for an asset id and optional content
	/// representation list, matching the original's scheme: `{id}` or
	/// `{id}-{md5(crpl)}`.
	fn asset_file(&self, id: &str, crpl: Option<&str>) -> PathBuf {
		let name = match crpl {
			Some(c) if !c.is_empty() => format!("{id}-{}", md5::hex(c.as_bytes())),
			_ => id.to_string(),
		};
		self.assets.join(name)
	}

	fn local_png_or_octet(path: &PathBuf) -> Response {
		match std::fs::read(path) {
			Ok(bytes) => Response::new(200, "application/octet-stream", bytes),
			Err(_) => Response::not_found(),
		}
	}

	/// Serves one asset by id (optionally a specific representation).
	pub(crate) fn serve_asset(&self, id: &str, crpl: Option<&str>) -> Response {
		if id.is_empty() {
			return Response::status(400);
		}
		let path = self.asset_file(id, crpl);

		// A cached copy is served in every mode, so repeated loads stay
		// local even when online.
		if path.exists() {
			return Self::local_png_or_octet(&path);
		}
		// Fall back to a plain-id cache file (how uploads and the
		// original's non-specifier path name things).
		let by_id = self.assets.join(id);
		if by_id.exists() {
			return Self::local_png_or_octet(&by_id);
		}

		if self.mode == Mode::Regular {
			log::warn!("offline: asset {id} not cached (regular mode)");
			return Response::not_found();
		}

		// Reflection and Asset Grab fetch upstream. The server fetches it
		// itself rather than redirecting Studio, because Studio's own
		// requests are rewritten back to localhost by the hook and would
		// loop. Asset Grab also caches the result.
		let mut url = format!("{UPSTREAM}/v1/asset/?id={id}&permissionContext=ignoreUniverse&xcachesplit=0");
		if let Some(c) = crpl.filter(|c| !c.is_empty()) {
			url = format!("{UPSTREAM}/v1/asset/?id={id}&contentRepresentationPriorityList={c}&permissionContext=ignoreUniverse&xcachesplit=0");
		}
		match self.fetch_upstream(&url) {
			Fetched::Ok(bytes) => {
				if self.mode == Mode::AssetGrab {
					if let Err(e) = std::fs::write(&path, &bytes) {
						log::warn!("offline: caching asset {id}: {e}");
					} else {
						log::info!("offline: grabbed asset {id}");
					}
				}
				Response::new(200, "application/octet-stream", bytes)
			}
			Fetched::Status(s) => Response::status(s),
			Fetched::Err => Response::status(500),
		}
	}

	/// The batch asset endpoint. Regular mode answers from the cache;
	/// the other modes proxy the batch upstream, cache each asset, and
	/// point the locations back at this server.
	pub(crate) fn assets_batch(&self, body: &[u8]) -> Response {
		let requests: Vec<BatchRequestEntry> = match serde_json::from_slice(body) {
			Ok(r) => r,
			Err(e) => {
				log::warn!("offline: bad batch request: {e}");
				return Response::status(400);
			}
		};

		if self.mode == Mode::Regular {
			return self.batch_from_cache(&requests);
		}
		self.batch_upstream(requests)
	}

	fn batch_from_cache(&self, requests: &[BatchRequestEntry]) -> Response {
		let entries: Vec<BatchResponseEntry> = requests
			.iter()
			.map(|r| {
				let id = r.assetId.to_string();
				if self.assets.join(&id).exists() {
					BatchResponseEntry {
						location: Some(format!("http://localhost:{}/ddl/{id}", self.port)),
						requestId: r.requestId.clone(),
						isArchived: false,
						assetTypeId: asset_type_to_id(&r.assetType).unwrap_or(1) as i64,
						isRecordable: true,
						errors: None,
						contentRepresentationSpecifier: None,
						assetMetadatas: None,
					}
				} else {
					BatchResponseEntry {
						location: None,
						requestId: r.requestId.clone(),
						isArchived: false,
						assetTypeId: 0,
						isRecordable: false,
						errors: Some(json!([{
							"code": 404,
							"message": "Request asset was not found",
							"customErrorCode": 14
						}])),
						contentRepresentationSpecifier: None,
						assetMetadatas: None,
					}
				}
			})
			.collect();
		Response::json(serde_json::to_vec(&entries).unwrap_or_default())
	}

	fn batch_upstream(&self, requests: Vec<BatchRequestEntry>) -> Response {
		let url = format!("{UPSTREAM}/v1/assets/batch");
		let mut req = agent().post(&url).header("Content-Type", "application/json");
		if let Some(c) = &self.cookie {
			req = req.header("Cookie", &format!(".ROBLOSECURITY={c}"));
		}
		let mut resp = match req.send_json(&requests) {
			Ok(r) => r,
			Err(e) => {
				log::error!("offline: batch upstream failed: {e}");
				return Response::status(500);
			}
		};
		let status = resp.status().as_u16();
		if status != 200 {
			log::error!("offline: batch upstream status {status}");
			return Response::status(status);
		}
		let bytes = match resp.body_mut().with_config().limit(64 << 20).read_to_vec() {
			Ok(b) => b,
			Err(_) => return Response::status(500),
		};
		let mut entries: Vec<BatchResponseEntry> = match serde_json::from_slice(&bytes) {
			Ok(e) => e,
			Err(e) => {
				log::error!("offline: parsing batch response: {e}");
				return Response::status(500);
			}
		};

		let id_of: std::collections::HashMap<&str, i64> =
			requests.iter().map(|r| (r.requestId.as_str(), r.assetId)).collect();

		for entry in &mut entries {
			let Some(&asset_id) = id_of.get(entry.requestId.as_str()) else {
				continue;
			};
			let name = match &entry.contentRepresentationSpecifier {
				Some(crs) => format!("{asset_id}-{}", md5::hex(crs.to_string().as_bytes())),
				None => asset_id.to_string(),
			};
			let path = self.assets.join(&name);
			if !path.exists() {
				if let Some(loc) = &entry.location {
					if let Fetched::Ok(bytes) = self.fetch_upstream(loc) {
						if let Err(e) = std::fs::write(&path, &bytes) {
							log::warn!("offline: caching asset {asset_id}: {e}");
						} else {
							log::info!("offline: grabbed asset {asset_id}");
						}
					}
				}
			}
			entry.location = Some(format!("http://localhost:{}/ddl/{name}", self.port));
		}

		Response::json(serde_json::to_vec(&entries).unwrap_or_default())
	}

	fn fetch_upstream(&self, url: &str) -> Fetched {
		let mut req = agent().get(url);
		if let Some(c) = &self.cookie {
			req = req.header("Cookie", &format!(".ROBLOSECURITY={c}"));
		}
		match req.call() {
			Ok(mut resp) => {
				let status = resp.status().as_u16();
				if status != 200 {
					return Fetched::Status(status);
				}
				match resp.body_mut().with_config().limit(256 << 20).read_to_vec() {
					Ok(bytes) => Fetched::Ok(bytes),
					Err(_) => Fetched::Err,
				}
			}
			Err(e) => {
				log::error!("offline: upstream fetch failed: {e}");
				Fetched::Err
			}
		}
	}

	/// Starts a `CreateAssetAsync` upload: stores the pending operation
	/// and returns its id. The asset is written when the operation is
	/// polled (see [`Server::get_operation`]).
	pub(crate) fn create_asset(&self, req: &Request) -> Response {
		let ct = req.headers.get("content-type").cloned().unwrap_or_default();
		let parts = parse_multipart(&ct, &req.body);

		let request_json = parts.iter().find(|(n, _)| n == "request").map(|(_, v)| v);
		let content = parts
			.iter()
			.find(|(n, _)| n == "fileContent")
			.map(|(_, v)| v.clone())
			.unwrap_or_default();

		let meta: Value = request_json
			.and_then(|b| serde_json::from_slice(b).ok())
			.unwrap_or_else(|| json!({}));

		let op_id = hex(&random(16));
		let op = Operation {
			asset_type: meta["assetType"].as_str().unwrap_or("Model").to_string(),
			display_name: meta["displayName"].as_str().unwrap_or("").to_string(),
			description: meta["description"].as_str().unwrap_or("").to_string(),
			user_id: meta["creationContext"]["creator"]["userId"]
				.as_u64()
				.map(|u| u.to_string())
				.unwrap_or_else(|| "1".into()),
			content,
			asset_id: None,
		};
		if let Ok(mut ops) = self.operations.lock() {
			ops.insert(op_id.clone(), op);
		}

		Response::json(
			json!({ "path": format!("operations/{op_id}"), "operationId": op_id, "done": false })
				.to_string(),
		)
	}

	/// Polls (and on first poll completes) a `CreateAssetAsync` upload,
	/// writing the uploaded bytes to the cache under a fresh asset id.
	pub(crate) fn get_operation(&self, op_id: &str) -> Response {
		let Ok(mut ops) = self.operations.lock() else {
			return Response::status(500);
		};
		let Some(op) = ops.get_mut(op_id) else {
			return Response::not_found();
		};

		if op.asset_id.is_none() {
			let id = self.unique_asset_id();
			if let Err(e) = std::fs::write(self.assets.join(id.to_string()), &op.content) {
				log::error!("offline: writing uploaded asset: {e}");
			}
			op.asset_id = Some(id);
		}
		let asset_id = op.asset_id.unwrap().to_string();

		Response::json(
			json!({
				"path": format!("operations/{op_id}"),
				"operationId": op_id,
				"done": true,
				"response": {
					"path": format!("assets/{asset_id}"),
					"revisionId": "1",
					"revisionCreateTime": rfc3339_now(),
					"assetId": asset_id,
					"displayName": op.display_name,
					"description": op.description,
					"assetType": op.asset_type,
					"creationContext": { "creator": { "userId": op.user_id } },
					"moderationResult": { "moderationState": "Approved" },
					"state": "Active"
				}
			})
			.to_string(),
		)
	}

	fn unique_asset_id(&self) -> u64 {
		loop {
			let n = u64::from_le_bytes(random(8).try_into().unwrap_or([0; 8]));
			let id = 10_000_000_000_000 + n % 8_999_999_999_999_999;
			if !self.assets.join(id.to_string()).exists() {
				return id;
			}
		}
	}
}

enum Fetched {
	Ok(Vec<u8>),
	Status(u16),
	Err,
}

/// Parses `multipart/form-data`, returning `(name, bytes)` per part.
fn parse_multipart(content_type: &str, body: &[u8]) -> Vec<(String, Vec<u8>)> {
	let Some(boundary) = content_type.split("boundary=").nth(1) else {
		return Vec::new();
	};
	let boundary = boundary.trim().trim_matches('"');
	let delim = format!("--{boundary}");
	let delim = delim.as_bytes();

	let mut parts = Vec::new();
	let mut rest = body;
	// Skip to the first boundary.
	if let Some(pos) = find(rest, delim) {
		rest = &rest[pos + delim.len()..];
	} else {
		return parts;
	}
	loop {
		// After a boundary comes CRLF, then the part, up to the next
		// "\r\n--boundary". A trailing "--" marks the end.
		if rest.starts_with(b"--") {
			break;
		}
		rest = rest.strip_prefix(b"\r\n").unwrap_or(rest);
		let next = format!("\r\n--{boundary}");
		let end = match find(rest, next.as_bytes()) {
			Some(e) => e,
			None => break,
		};
		let part = &rest[..end];
		rest = &rest[end + next.len()..];

		if let Some(hdr_end) = find(part, b"\r\n\r\n") {
			let headers = &part[..hdr_end];
			let data = &part[hdr_end + 4..];
			if let Some(name) = part_name(headers) {
				parts.push((name, data.to_vec()));
			}
		}
	}
	parts
}

fn part_name(headers: &[u8]) -> Option<String> {
	let text = String::from_utf8_lossy(headers);
	for line in text.split("\r\n") {
		let lower = line.to_ascii_lowercase();
		if lower.starts_with("content-disposition:") {
			if let Some(i) = line.find("name=\"") {
				let rest = &line[i + 6..];
				if let Some(end) = rest.find('"') {
					return Some(rest[..end].to_string());
				}
			}
		}
	}
	None
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
	if needle.is_empty() || haystack.len() < needle.len() {
		return None;
	}
	haystack.windows(needle.len()).position(|w| w == needle)
}

fn random(n: usize) -> Vec<u8> {
	use std::io::Read;
	if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
		let mut buf = vec![0u8; n];
		if f.read_exact(&mut buf).is_ok() {
			return buf;
		}
	}
	let mut state = now_secs() ^ 0x9e3779b97f4a7c15;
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

fn now_secs() -> u64 {
	SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// A minimal UTC RFC 3339 timestamp (seconds resolution) for the upload
/// response, without pulling in a date crate.
fn rfc3339_now() -> String {
	let secs = now_secs() as i64;
	let days = secs.div_euclid(86_400);
	let tod = secs.rem_euclid(86_400);
	let (h, mi, s) = (tod / 3600, (tod % 3600) / 60, tod % 60);
	let (y, m, d) = civil_from_days(days);
	format!("{y:04}-{m:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")
}

/// Converts days since the Unix epoch to a (year, month, day) in the
/// proleptic Gregorian calendar (Howard Hinnant's algorithm).
fn civil_from_days(z: i64) -> (i64, i64, i64) {
	let z = z + 719_468;
	let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
	let doe = z - era * 146_097;
	let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
	let y = yoe + era * 400;
	let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
	let mp = (5 * doy + 2) / 153;
	let d = doy - (153 * mp + 2) / 5 + 1;
	let m = if mp < 10 { mp + 3 } else { mp - 9 };
	(if m <= 2 { y + 1 } else { y }, m, d)
}

/// Roblox asset-type name to its numeric id, for batch cache responses.
fn asset_type_to_id(t: &str) -> Option<u32> {
	Some(match t {
		"Image" => 1,
		"TShirt" => 2,
		"Audio" => 3,
		"Mesh" => 4,
		"Lua" => 5,
		"Hat" => 8,
		"Place" => 9,
		"Model" => 10,
		"Shirt" => 11,
		"Pants" => 12,
		"Decal" => 13,
		"Head" => 17,
		"Face" => 18,
		"Gear" => 19,
		"Badge" => 21,
		"Animation" => 24,
		"Package" => 32,
		"Plugin" => 38,
		"MeshPart" => 40,
		"HairAccessory" => 41,
		"FaceAccessory" => 42,
		"NeckAccessory" => 43,
		"ShoulderAccessory" => 44,
		"FrontAccessory" => 45,
		"BackAccessory" => 46,
		"WaistAccessory" => 47,
		"Video" => 62,
		"FontFamily" => 73,
		"DynamicHead" => 79,
		_ => return None,
	})
}

#[cfg(test)]
mod tests {
	use super::{civil_from_days, parse_multipart};

	#[test]
	fn multipart_two_fields() {
		let body = b"--B\r\nContent-Disposition: form-data; name=\"request\"\r\n\r\n{\"a\":1}\r\n--B\r\nContent-Disposition: form-data; name=\"fileContent\"; filename=\"m.fbx\"\r\nContent-Type: application/octet-stream\r\n\r\n\x00\x01\x02\r\n--B--\r\n";
		let parts = parse_multipart("multipart/form-data; boundary=B", body);
		assert_eq!(parts.len(), 2);
		assert_eq!(parts[0].0, "request");
		assert_eq!(parts[0].1, b"{\"a\":1}");
		assert_eq!(parts[1].0, "fileContent");
		assert_eq!(parts[1].1, vec![0, 1, 2]);
	}

	#[test]
	fn epoch_date() {
		assert_eq!(civil_from_days(0), (1970, 1, 1));
		assert_eq!(civil_from_days(19723), (2024, 1, 1));
	}
}
