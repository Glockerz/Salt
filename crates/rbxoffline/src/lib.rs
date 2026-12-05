//! A local stand-in for the Roblox web APIs Roblox Studio talks to, so
//! Salt can open and edit a place with no account and, in "regular"
//! mode, no network at all.
//!
//! This is a Rust port of the server side of
//! [studio-offline](https://github.com/Roblox-Devs/studio-offline) by
//! Roblox-Devs, rebuilt on the standard library and Salt's existing
//! `ureq` instead of tokio/axum/reqwest, and driven by Salt's config.
//!
//! A frozen hook library loaded into Studio (see `crates/studio-hook`)
//! rewrites every request's scheme to `http` and host to `localhost`,
//! so every Roblox subdomain arrives here on one port, routed by path.
//! Because all hosts collapse to one, routing ignores the host and
//! matches on the path alone, exactly as the original does.

mod asset;
mod http;
mod md5;
mod oauth;
mod payloads;

use std::collections::HashMap;
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::json;

use crate::http::{Request, Response};

/// How assets missing from the local cache are handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
	/// Redirect asset requests to real Roblox. Needs the network, keeps
	/// nothing, but every asset the place uses loads.
	Reflection,
	/// Fetch missing assets from Roblox with the user's cookie and cache
	/// them, so they are available offline next time.
	AssetGrab,
	/// Serve only already-cached assets; fully offline.
	Regular,
}

impl Mode {
	/// Parses the config string (see `salt::config::OFFLINE_MODES`).
	pub fn parse(s: &str) -> Option<Mode> {
		match s {
			"reflection" => Some(Mode::Reflection),
			"assetgrab" => Some(Mode::AssetGrab),
			"regular" => Some(Mode::Regular),
			_ => None,
		}
	}
}

/// One in-flight `CreateAssetAsync` upload.
struct Operation {
	asset_type: String,
	display_name: String,
	description: String,
	user_id: String,
	content: Vec<u8>,
	asset_id: Option<u64>,
}

/// The server's shared state, held behind an `Arc` and read from every
/// connection thread.
pub struct Server {
	port: u16,
	mode: Mode,
	/// Directory where cached and uploaded assets live (writable).
	assets: PathBuf,
	/// The `.ROBLOSECURITY` cookie for Asset Grab mode, if provided.
	cookie: Option<String>,
	operations: Mutex<HashMap<String, Operation>>,
	running: AtomicBool,
}

/// A running server. Dropping it or calling [`Handle::stop`] shuts the
/// listener down.
pub struct Handle {
	server: Arc<Server>,
	port: u16,
}

impl Handle {
	pub fn stop(&self) {
		self.server.running.store(false, Ordering::SeqCst);
		// Unblock the accept() loop with a throwaway connection.
		if let Ok(s) = TcpStream::connect(("127.0.0.1", self.port)) {
			let _ = s.shutdown(Shutdown::Both);
		}
	}
}

impl Drop for Handle {
	fn drop(&mut self) {
		self.stop();
	}
}

impl Server {
	/// Starts the server on `127.0.0.1:port`. Returns at once; the
	/// listener runs on its own thread. `assets` is created if missing.
	pub fn start(
		port: u16,
		mode: Mode,
		assets: PathBuf,
		cookie: Option<String>,
	) -> std::io::Result<Handle> {
		std::fs::create_dir_all(&assets)?;
		let listener = TcpListener::bind(("127.0.0.1", port))?;
		let server = Arc::new(Server {
			port,
			mode,
			assets,
			cookie,
			operations: Mutex::new(HashMap::new()),
			running: AtomicBool::new(true),
		});
		let handle = Handle { server: server.clone(), port };

		std::thread::Builder::new()
			.name("rbxoffline".into())
			.spawn(move || server.accept_loop(listener))?;

		log::info!("offline: serving {mode:?} on 127.0.0.1:{port}");
		Ok(handle)
	}

	fn accept_loop(self: Arc<Self>, listener: TcpListener) {
		for stream in listener.incoming() {
			if !self.running.load(Ordering::SeqCst) {
				break;
			}
			let Ok(stream) = stream else { continue };
			let me = self.clone();
			// A thread per request: a local, single-client server never
			// has many at once, and each closes when its request is done.
			let _ = std::thread::Builder::new()
				.name("rbxoffline-conn".into())
				.spawn(move || me.serve_one(stream));
		}
	}

	fn serve_one(&self, stream: TcpStream) {
		let req = match http::read_request(&stream) {
			Ok(Some(req)) => req,
			Ok(None) => return,
			Err(e) => {
				log::debug!("offline: reading request: {e}");
				return;
			}
		};
		let resp = self.route(&req);
		log::debug!("offline: {} {} -> {}", req.method, req.path, resp.status);
		http::write_response(stream, &resp);
	}

	/// Maps a request to a response by path, host ignored.
	fn route(&self, req: &Request) -> Response {
		let m = req.method.as_str();
		let p = req.path.as_str();
		let rw = |s: &str| payloads::host_rewrite(s, self.port);

		match (m, p) {
			// Client settings (FFlags).
			("GET", "/v2/settings/application/PCStudioApp") => {
				Response::json(rw(payloads::CLIENT_SETTINGS))
			}

			// OAuth.
			("GET", "/oauth/.well-known/openid-configuration") => {
				Response::json(rw(payloads::OPENID))
			}
			("POST", "/oauth/v1/token") => oauth::token(self.port),
			("GET", "/oauth/v1/userinfo") => Response::json(rw(payloads::USERINFO)),
			("GET", "/oauth/v1/authorize") => {
				Response::new(200, "text/html; charset=utf-8", payloads::AUTHORIZE_HTML.as_bytes().to_vec())
			}

			// Account / user stubs.
			("POST", "/v2/logout") => Response::json("{}"),
			("GET", "/v1/users/authenticated") => Response::json(payloads::AUTHENTICATED),
			("GET", "/studio-user-settings/v1/user/studiodata/InstalledPluginsAsJson_V001") => {
				Response::json("{}")
			}
			("GET", "/studio-user-settings/plugin-permissions/v2/plugins") => {
				Response::json(r#"{"data":[]}"#)
			}
			("GET", "/my/settings/json") => Response::json(payloads::MYSETTINGS),
			("GET", "/studio-user-settings/v1/user/studiodata/BetaFeatureInformation") => {
				Response::json(payloads::BETA_FEATURES)
			}
			("GET", "/studio-open-place/v1/openplace") => Response::json(payloads::OPENPLACE),
			("POST", "/asset-permissions-api/v1/assets/check-permissions") => {
				Response::json(r#"{"results":[{"value":{"status":"NoPermission"}}]}"#)
			}
			("GET", "/v1/gametemplates") => Response::json(payloads::GAMETEMPLATES),
			("GET", "/v1/games/icons") => Response::json(rw(payloads::GAMES_THUMBNAILS)),
			("GET", "/player-policy-service/v1/player-policy-client") => {
				Response::json(player_policy())
			}
			("GET", "/v1/not-approved") => Response::json("{}"),
			("GET", "/headshot") => {
				Response::new(200, "image/png", payloads::HEADSHOT_PNG.to_vec())
			}
			("GET", "/renders/places/default.png") => {
				Response::new(200, "image/png", payloads::PLACE_PNG.to_vec())
			}

			// Universal app config.
			("GET", "/universal-app-configuration/v1/behaviors/studio/content") => {
				Response::json(rw(payloads::UAC_CONTENT))
			}
			("GET", "/universal-app-configuration/v1/behavior-contents") => {
				Response::json(payloads::UAC_BEHAVIOR)
			}
			("GET", "/guac-v2/v1/bundles/studio") => Response::json("{}"),

			// Telemetry / machine validation stubs.
			("GET" | "POST", "/game/validate-machine" | "/validate-machine") => {
				Response::json(r#"{"success":true,"message":""}"#)
			}
			("GET" | "POST", "/studio/pbe") => Response::json("{}"),
			("GET", "/v1.0/SequenceStatistics/BatchAddToSequencesV2") => {
				Response::json(sequence_statistics())
			}

			// Asset delivery.
			("GET", "/v1/asset" | "/v1/asset/") => {
				let id = req.param("id").unwrap_or_default();
				let crpl = req.param("contentRepresentationPriorityList");
				self.serve_asset(&id, crpl.as_deref())
			}
			("POST", "/v1/assets/batch" | "/v1/assets/batch/") => self.assets_batch(&req.body),

			// Asset uploads (CreateAssetAsync).
			("POST", "/assets/user-auth/v1/assets" | "/assets/user-auth/v1/assets/") => {
				self.create_asset(req)
			}

			// Path-parameter routes.
			_ => self.route_with_params(m, p),
		}
	}

	fn route_with_params(&self, method: &str, path: &str) -> Response {
		// /ddl/{id}
		if method == "GET" {
			if let Some(id) = path.strip_prefix("/ddl/") {
				return self.serve_asset(id, None);
			}
			// /v2/assets/{id}/details
			if path.starts_with("/v2/assets/") && path.ends_with("/details") {
				return Response::json(payloads::ECONOMY_DETAILS);
			}
			// /v2/users/{id}/groups/roles
			if path.starts_with("/v2/users/") && path.ends_with("/groups/roles") {
				return Response::json(r#"{"data":[]}"#);
			}
			// /assets/user-auth/v1/operations/{id}
			if let Some(id) = path.strip_prefix("/assets/user-auth/v1/operations/") {
				return self.get_operation(id.trim_end_matches('/'));
			}
		}
		log::debug!("offline: unhandled {method} {path}");
		Response::not_found()
	}
}

fn player_policy() -> String {
	json!({
		"isSubjectToChinaPolicies": false,
		"arePaidRandomItemsRestricted": false,
		"isPaidItemTradingAllowed": true,
		"areAdsAllowed": true,
		"allowedExternalLinkReferences": ["Discord", "YouTube", "Twitch", "Facebook", "X", "Guilded"],
		"isEligibleToPurchaseSubscription": true,
		"isEligibleToPurchaseCommerceProduct": true,
		"isContentSharingAllowed": true,
		"isPhotoToAvatarAllowed": false
	})
	.to_string()
}

fn sequence_statistics() -> String {
	json!({
		"Version": "1.1",
		"Content": { "Headers": [] },
		"StatusCode": "OK",
		"ReasonPhrase": "OK",
		"Headers": [],
		"TrailingHeaders": [],
		"RequestMessage": null,
		"IsSuccessStatusCode": true
	})
	.to_string()
}
