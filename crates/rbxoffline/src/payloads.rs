//! The canned responses Studio's web APIs would normally give,
//! embedded in the binary so offline mode needs no installed data
//! files. The JSON ones that carry absolute URLs back to the local
//! server are rewritten at load time to the port the server listens on.

/// Rewrites the hardcoded local hosts in a payload to `localhost:port`,
/// the authority Studio reaches the server at once the hook has pointed
/// it there.
pub fn host_rewrite(s: &str, port: u16) -> String {
	s.replace("http://localhost", &format!("http://localhost:{port}"))
		.replace("http://127.0.0.1", &format!("http://localhost:{port}"))
}

macro_rules! text {
	($name:ident, $file:literal) => {
		pub const $name: &str = include_str!(concat!("../data/", $file));
	};
}

text!(OPENID, "openid.json");
text!(USERINFO, "userinfo.json");
text!(TOKEN, "token.json");
text!(AUTHORIZE_HTML, "authorize.html");
text!(CLIENT_SETTINGS, "client_settings.json");
text!(UAC_CONTENT, "uac_content.json");
text!(UAC_BEHAVIOR, "uac_behavior.json");
text!(BETA_FEATURES, "beta_features.json");
text!(OPENPLACE, "openplace.json");
text!(GAMETEMPLATES, "gametemplates.json");
text!(MYSETTINGS, "mysettings.json");
text!(AUTHENTICATED, "authenticated.json");
text!(ECONOMY_DETAILS, "economy_details.json");
text!(GAMES_THUMBNAILS, "games_thumbnails.json");

pub const HEADSHOT_PNG: &[u8] = include_bytes!("../data/headshot.png");
pub const PLACE_PNG: &[u8] = include_bytes!("../data/place.png");
