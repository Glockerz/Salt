//! Salt's configuration, compatible with the Go version's config.toml.

use std::collections::BTreeMap;
use std::path::PathBuf;

use rbxbin::FFlags;
use serde::{Deserialize, Serialize};

use crate::dirs::DIRS;
use crate::sysinfo::INFO;

pub const DXVK_VERSION: &str = "3.1";
pub const DXVK_SAREK_VERSION: &str = "Sarek-1.11.0-async";
pub const WEBVIEW_VERSION: &str = "144.0.3719.92";
/// Used when enabling virtual desktops and the screen size is unknown.
pub const DESKTOP_RESOLUTION: &str = "1600x900";

/// The sizes Wine accepts for a virtual desktop. For any other size it
/// fails to set the desktop's mode and covers the whole screen instead,
/// panels included.
pub const DESKTOP_SIZES: &[(u32, u32)] = &[
	(640, 480),
	(800, 600),
	(1024, 768),
	(1152, 864),
	(1280, 720),
	(1280, 800),
	(1280, 960),
	(1280, 1024),
	(1366, 768),
	(1400, 1050),
	(1440, 900),
	(1600, 900),
	(1600, 1200),
	(1680, 1050),
	(1920, 1080),
	(1920, 1200),
	(2048, 1536),
	(2560, 1440),
	(2560, 1600),
	(3840, 2160),
];

/// Order must match the renderer model in the manager UI.
pub const RENDERERS: &[&str] = &["D3D11", "D3D11FL10", "DXVK", "DXVK-Sarek", "Vulkan"];

/// Order must match the appearance model in the manager UI.
pub const THEMES: &[&str] = &["auto", "light", "dark"];

/// Where Roblox's own log is read from.
pub const LOG_SOURCES: &[&str] = &["file", "debugger"];

/// How Salt's offline mode serves assets. Order must match the manager
/// UI. "reflection": 302-redirect asset requests to real Roblox (needs
/// the network, but no cached files); "assetgrab": fetch missing assets
/// from Roblox with the user's cookie and cache them for later offline
/// use; "regular": serve only already-cached assets, fully offline.
pub const OFFLINE_MODES: &[&str] = &["reflection", "assetgrab", "regular"];

/// When Blender changes reach Studio. Order must match the manager UI.
/// "live": while you edit; "save": when the .blend file is saved;
/// "manual": only when asked (Blender's Send button or an AI tool).
pub const BLENDER_SYNC: &[&str] = &["live", "save", "manual", "off"];

/// What a Blender mesh becomes in Studio. Order must match the manager UI.
/// "editable": an EditableMesh preview, instant but not saved with the
/// place until committed; "asset": uploaded with the Studio user's
/// account on every sync, so it is saved, but never live.
pub const BLENDER_MESH: &[&str] = &["editable", "asset"];

/// Salt's Studio link: the local server Salt's Studio plugin, AI tools
/// and the Blender add-on talk to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Link {
	/// Install the Studio plugin and serve the link.
	pub enabled: bool,
	/// TCP port on 127.0.0.1.
	pub port: u16,
	pub blender_sync: String,
	pub blender_mesh: String,
	/// Studs per Blender unit.
	pub blender_scale: f64,
	/// Send Blender image textures (color maps) as well as geometry.
	pub blender_textures: bool,
	/// When a mesh already in Studio is sent again, keep the part where
	/// it was moved or rotated to in Studio.
	pub keep_position: bool,
}

impl Default for Link {
	fn default() -> Self {
		Link {
			enabled: true,
			port: 13470,
			blender_sync: "live".into(),
			blender_mesh: "editable".into(),
			blender_scale: 1.0,
			blender_textures: true,
			keep_position: false,
		}
	}
}

impl Link {
	/// When Blender updates are accepted, given the mesh kind: an asset
	/// is uploaded on every update, so it is never live.
	pub fn effective_sync(&self) -> &str {
		if self.blender_mesh == "asset" && self.blender_sync == "live" {
			"save"
		} else {
			&self.blender_sync
		}
	}

	/// Whether an update sent for `reason` ("live", "save" or "manual")
	/// is accepted under the current settings.
	pub fn accepts(&self, reason: &str) -> bool {
		if !self.enabled || !matches!(reason, "live" | "save" | "manual") {
			return false;
		}
		match (self.effective_sync(), reason) {
			("off", _) => false,
			("live", _) => true,
			("save", "save" | "manual") => true,
			("manual", "manual") => true,
			_ => false,
		}
	}
}

/// Salt's offline mode: run Studio against a local server that stands
/// in for Roblox's web APIs, so Studio opens and edits a place with no
/// account and (in "regular" mode) no network. A frozen hook library is
/// loaded into Studio to point its traffic at the local server; see
/// `crates/studio-hook`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Offline {
	/// Run Studio offline. When off, nothing in this section applies.
	pub enabled: bool,
	/// One of [`OFFLINE_MODES`].
	pub mode: String,
	/// TCP port the local server listens on (127.0.0.1). The hook
	/// library points Studio at this port, so both must agree; Salt
	/// passes it to the hook, so changing it here is enough.
	pub port: u16,
}

impl Default for Offline {
	fn default() -> Self {
		Offline {
			enabled: false,
			mode: "regular".into(),
			// A high port: a Flatpak sandbox cannot bind below 1024.
			port: 52013,
		}
	}
}

/// Studio's look, applied by Salt before Studio starts. Colors are
/// "#RRGGBB"; an empty one keeps Roblox's.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StudioTheme {
	/// Patch the colors below into Studio's own theme.
	pub custom: bool,
	/// Panel background; the other surfaces are derived from it.
	pub background: String,
	pub text: String,
	pub accent: String,
	/// The script editor's background, if not the one derived from
	/// `background`.
	pub editor_background: String,
	/// Script editor colors by Studio's names (see skin::SYNTAX).
	pub syntax: BTreeMap<String, String>,
	/// Script editor font family and size in points; empty or 0 keeps
	/// Studio's setting.
	pub editor_font: String,
	pub editor_font_size: u32,
	/// Output window and command bar font.
	pub output_font: String,
	pub output_font_size: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Studio {
	pub webview: String,
	pub wineroot: String,
	pub renderer: String,
	#[serde(rename = "virtual_desktop")]
	pub desktop: String,
	#[serde(rename = "gpu")]
	pub forced_gpu: String,
	pub launcher: String,
	pub discord_rpc: bool,
	pub gamemode: bool,
	pub env: BTreeMap<String, String>,
	pub fflags: FFlags,
	pub forced_version: String,
	pub channel: String,

	/// "file" tails the log files Studio writes itself. "debugger"
	/// reads them from Wine's debug channel (`warn+seh`) like the Go
	/// version, which makes every Studio thread that logs write through
	/// Wine's stderr pipe synchronously.
	pub log_source: String,

	/// Deprecated; any value selects the DXVK renderer.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub dxvk: Option<toml::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
	pub studio: Studio,
	/// Merged into studio.env; kept for backwards compatibility.
	pub env: BTreeMap<String, String>,
	pub debug: bool,
	/// Salt's icon: "auto" follows the desktop theme, or "black"/"white".
	pub icon: String,
	/// Salt's appearance: "auto" follows the system, or "light"/"dark".
	pub theme: String,
	/// Install new Salt releases in the background (flatpak only).
	pub auto_update: bool,
	pub link: Link,
	pub studio_theme: StudioTheme,
	pub offline: Offline,
}

impl Default for Studio {
	fn default() -> Self {
		let cards = &INFO.cards;
		Studio {
			webview: WEBVIEW_VERSION.into(),
			// Kombucha builds are glibc-only.
			wineroot: if INFO.libc.contains("musl") {
				String::new()
			} else {
				DIRS.wine_path.display().to_string()
			},
			renderer: "DXVK".into(),
			desktop: String::new(),
			// Prefer the discrete GPU on hybrid systems.
			forced_gpu: if cards.len() >= 2 && cards[0].embedded {
				cards[1].addr()
			} else {
				String::new()
			},
			launcher: String::new(),
			discord_rpc: true,
			gamemode: true,
			env: BTreeMap::new(),
			fflags: FFlags::new(),
			forced_version: String::new(),
			channel: String::new(),
			log_source: "file".into(),
			dxvk: None,
		}
	}
}

impl Default for Config {
	fn default() -> Self {
		Config {
			studio: Studio::default(),
			env: BTreeMap::new(),
			debug: false,
			icon: "auto".into(),
			theme: "auto".into(),
			auto_update: true,
			link: Link::default(),
			studio_theme: StudioTheme::default(),
			offline: Offline::default(),
		}
	}
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
	#[error("renderer must be one of {RENDERERS:?}")]
	Renderer,
	#[error("log_source must be one of {LOG_SOURCES:?}")]
	LogSource,
	#[error("icon must be one of {:?}", crate::icon::SETTINGS)]
	Icon,
	#[error("theme must be one of {THEMES:?}")]
	Theme,
	#[error("virtual_desktop must be a resolution like 1920x1080")]
	Desktop,
	#[error("link.blender_sync must be one of {BLENDER_SYNC:?}")]
	BlenderSync,
	#[error("link.blender_mesh must be one of {BLENDER_MESH:?}")]
	BlenderMesh,
	#[error("link.blender_scale must be between 0.001 and 1000")]
	BlenderScale,
	#[error("link.port must be 1024 or higher")]
	LinkPort,
	#[error("offline.mode must be one of {OFFLINE_MODES:?}")]
	OfflineMode,
	#[error("offline.port must be 1024 or higher")]
	OfflinePort,
	#[error("offline.port must differ from link.port")]
	OfflinePortClash,
	#[error("studio_theme.{0} must be a color like #1E1E1E")]
	Color(String),
	#[error("studio_theme.{0} must be a font name without commas, sized 1 to 96")]
	Font(String),
	#[error("{0}")]
	Toml(#[from] toml::de::Error),
	#[error("{0}")]
	Encode(#[from] toml::ser::Error),
	#[error(transparent)]
	Io(#[from] std::io::Error),
}

impl Config {
	/// Loads the configuration file, or the defaults if there is none.
	pub fn load() -> Result<Config, Error> {
		match std::fs::read_to_string(&DIRS.config_path) {
			Ok(s) => Config::parse(&s),
			Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
			Err(e) => Err(e.into()),
		}
	}

	pub fn parse(s: &str) -> Result<Config, Error> {
		let mut cfg: Config = toml::from_str(s)?;
		let legacy = std::mem::take(&mut cfg.env);
		cfg.studio.env.extend(legacy);
		if cfg.studio.dxvk.take().is_some() {
			log::warn!("The DXVK option alongside its versioning has been deprecated, setting Renderer");
			cfg.studio.renderer = "DXVK".into();
		}
		cfg.validate()?;
		Ok(cfg)
	}

	pub fn validate(&self) -> Result<(), Error> {
		if !RENDERERS.contains(&self.studio.renderer.as_str()) {
			return Err(Error::Renderer);
		}
		if !LOG_SOURCES.contains(&self.studio.log_source.as_str()) {
			return Err(Error::LogSource);
		}
		if !crate::icon::SETTINGS.contains(&self.icon.as_str()) {
			return Err(Error::Icon);
		}
		if !THEMES.contains(&self.theme.as_str()) {
			return Err(Error::Theme);
		}
		if !self.studio.desktop.is_empty() && !valid_resolution(&self.studio.desktop) {
			return Err(Error::Desktop);
		}
		if !BLENDER_SYNC.contains(&self.link.blender_sync.as_str()) {
			return Err(Error::BlenderSync);
		}
		if !BLENDER_MESH.contains(&self.link.blender_mesh.as_str()) {
			return Err(Error::BlenderMesh);
		}
		if !(0.001..=1000.0).contains(&self.link.blender_scale) {
			return Err(Error::BlenderScale);
		}
		if self.link.port < 1024 {
			return Err(Error::LinkPort);
		}
		if !OFFLINE_MODES.contains(&self.offline.mode.as_str()) {
			return Err(Error::OfflineMode);
		}
		if self.offline.port < 1024 {
			return Err(Error::OfflinePort);
		}
		if self.offline.port == self.link.port {
			return Err(Error::OfflinePortClash);
		}
		self.studio_theme.validate()
	}
}

impl StudioTheme {
	pub fn validate(&self) -> Result<(), Error> {
		let colors = [
			("background", &self.background),
			("text", &self.text),
			("accent", &self.accent),
			("editor_background", &self.editor_background),
		];
		let syntax = self.syntax.iter().map(|(k, v)| (k.as_str(), v));
		for (name, v) in colors.into_iter().chain(syntax) {
			if !v.is_empty() && crate::skin::parse_color(v).is_none() {
				return Err(Error::Color(name.into()));
			}
		}
		for (name, family, size) in [
			("editor_font", &self.editor_font, self.editor_font_size),
			("output_font", &self.output_font, self.output_font_size),
		] {
			if family.contains([',', '\n', '<', '>']) || size > 96 {
				return Err(Error::Font(name.into()));
			}
		}
		Ok(())
	}
}

impl Config {
	/// The configuration with defaults stripped, as TOML.
	pub fn encode(&self) -> Result<String, Error> {
		let def = toml::Value::try_from(Config::default())?;
		let cur = toml::Value::try_from(self)?;
		let diff = match (def, cur) {
			(toml::Value::Table(d), toml::Value::Table(c)) => diff(&d, &c),
			_ => toml::Table::new(),
		};
		Ok(toml::to_string(&diff)?)
	}

	pub fn save(&self) -> Result<(), Error> {
		std::fs::create_dir_all(&DIRS.config)?;
		// Write atomically so a crash mid-save can't truncate the file.
		let tmp = DIRS.config_path.with_extension("toml.tmp");
		std::fs::write(&tmp, self.encode()?)?;
		std::fs::rename(tmp, &DIRS.config_path)?;
		Ok(())
	}
}

/// Whether `s` is a Wine desktop size, "WIDTHxHEIGHT".
pub fn valid_resolution(s: &str) -> bool {
	parse_resolution(s).is_some()
}

fn parse_resolution(s: &str) -> Option<(u32, u32)> {
	let num = |n: &str| -> Option<u32> {
		if n.is_empty() || n.len() > 5 || !n.bytes().all(|b| b.is_ascii_digit()) {
			return None;
		}
		n.parse().ok().filter(|&n| n > 0)
	};
	let (w, h) = s.split_once('x')?;
	Some((num(w)?, num(h)?))
}

/// Whether `s` is one of the sizes Wine accepts for a virtual desktop.
pub fn standard_resolution(s: &str) -> bool {
	parse_resolution(s).is_some_and(|r| DESKTOP_SIZES.contains(&r))
}

/// The largest size Wine accepts that fits in `w`x`h`.
pub fn fitting_resolution(w: u32, h: u32) -> String {
	let (w, h) = DESKTOP_SIZES
		.iter()
		.filter(|&&(sw, sh)| sw <= w && sh <= h)
		.max_by_key(|&&(sw, sh)| sw * sh)
		.copied()
		.unwrap_or(DESKTOP_SIZES[0]);
	format!("{w}x{h}")
}

/// The virtual desktop size to use for the configured one: itself when
/// Wine accepts it, else the largest accepted size within it.
pub fn desktop_size(s: &str) -> String {
	match parse_resolution(s) {
		_ if standard_resolution(s) => s.to_owned(),
		Some((w, h)) => fitting_resolution(w, h),
		None => DESKTOP_RESOLUTION.to_owned(),
	}
}

/// Moves an unreadable configuration file aside, so that saving
/// settings doesn't overwrite it with the defaults. Returns where it
/// went.
pub fn set_aside() -> Option<PathBuf> {
	let bad = DIRS.config_path.with_extension("toml.invalid");
	std::fs::rename(&DIRS.config_path, &bad).ok()?;
	Some(bad)
}

fn diff(def: &toml::Table, cur: &toml::Table) -> toml::Table {
	let mut out = toml::Table::new();
	for (k, v) in cur {
		match (def.get(k), v) {
			(Some(toml::Value::Table(d)), toml::Value::Table(c)) => {
				let sub = diff(d, c);
				if !sub.is_empty() {
					out.insert(k.clone(), toml::Value::Table(sub));
				}
			}
			(Some(d), c) if d == c => {}
			_ => {
				out.insert(k.clone(), v.clone());
			}
		}
	}
	out
}

impl Studio {
	pub fn dxvk_version(&self) -> Option<&'static str> {
		match self.renderer.as_str() {
			"DXVK" => Some(DXVK_VERSION),
			"DXVK-Sarek" => Some(DXVK_SAREK_VERSION),
			_ => None,
		}
	}

	pub fn launcher_path(&self) -> Option<PathBuf> {
		let name = self.launcher.split_whitespace().next()?;
		if name.contains('/') {
			return Some(PathBuf::from(name));
		}
		let path = std::env::var_os("PATH")?;
		std::env::split_paths(&path).map(|d| d.join(name)).find(|p| p.is_file())
	}
}

/// Location of the Vulkan layer manifest shipped next to the executable.
fn layer_dir() -> Option<PathBuf> {
	let exe = std::env::current_exe().ok()?;
	let dir = exe.parent()?.join("../share/vulkan/explicit_layer.d");
	dir.join("VkLayer_SALT_SaltLayer.json").exists().then_some(dir)
}

impl Config {
	/// Builds the Wineprefix for Studio with the environment the
	/// configuration calls for.
	pub fn prefix(&self) -> wine::Prefix {
		let mut pfx = wine::Prefix::new(DIRS.prefixes.join("studio"), &self.studio.wineroot);
		let mut env = self.studio.env.clone();

		if let Some(card) = INFO.cards.iter().find(|c| c.addr() == self.studio.forced_gpu) {
			log::debug!("Using GPU index={} card={}", card.index, card.product);
			env.insert("DRI_PRIME".into(), format!("{}:{}!", card.vendor_id, card.product_id));
			// Unset problematic variables that switcheroo-control may set.
			env.insert("__VK_LAYER_NV_optimus".into(), String::new());
			env.insert("VK_LOADER_DRIVERS_SELECT".into(), String::new());
			let vendors = if INFO.flatpak {
				"/usr/lib/x86_64-linux-gnu/GL/glvnd/egl_vendor.d/"
			} else {
				"/usr/share/glvnd/egl_vendor.d/"
			};
			let nvidia = card.driver.starts_with("nvidia");
			env.insert(
				"__EGL_VENDOR_LIBRARY_FILENAMES".into(),
				format!("{vendors}{}", if nvidia { "10_nvidia.json" } else { "50_mesa.json" }),
			);
			env.insert("__GLX_VENDOR_LIBRARY_NAME".into(), if nvidia { "nvidia" } else { "mesa" }.into());
			env.insert("__NV_PRIME_RENDER_OFFLOAD".into(), if nvidia { "1" } else { "0" }.into());
		}

		// Wine applies channel-specific options on top of the defaults in
		// effect when the channel is first named, so global clears must
		// come before "warn+seh"; the Go version put them after, which
		// left fixme:seh enabled and flooded the log.
		let mut debug: Vec<String> = env
			.remove("WINEDEBUG")
			.map(|d| d.split(',').filter(|s| !s.is_empty()).map(str::to_owned).collect())
			.unwrap_or_default();
		if !self.debug {
			debug.extend(["fixme-all", "err-kerberos", "err-ntlm", "err-combase"].map(String::from));
		}
		if self.studio.log_source == "debugger" {
			debug.push("warn+seh".into());
		}
		if !debug.is_empty() {
			env.insert("WINEDEBUG".into(), debug.join(","));
		}

		env.insert("XR_LOADER_DEBUG".into(), "none".into());
		let overrides = env.entry("WINEDLLOVERRIDES".into()).or_default();
		if !overrides.is_empty() {
			overrides.push(';');
		}
		overrides.push_str("dxdiagn,winemenubuilder.exe,mscoree,mshtml=");

		let (angle, d3d) = match self.studio.renderer.as_str() {
			"D3D11" | "D3D11FL10" => ("gl", "gl"),
			_ => ("vulkan", "vulkan"),
		};
		// Inside a virtual desktop, WebView2's GPU frames reach the screen
		// only now and then: the login page stays blank if it loaded while
		// the window was covered, and typed text shows up seconds late.
		// Drawing in software through Wine's own windows avoids both.
		let gpu = if self.studio.desktop.is_empty() { "" } else { "--disable-gpu " };
		// The user's own arguments go last, so they can override these.
		let args = env.entry("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS".into()).or_default();
		*args = format!("{gpu}--in-process-gpu --use-angle={angle} {args}").trim_end().to_owned();
		env.insert("WINE_D3D_CONFIG".into(), format!("renderer={d3d}"));
		if self.studio.renderer == "Vulkan" {
			env.insert("VK_LOADER_LAYERS_ENABLE".into(), "VK_LAYER_SALT_SaltLayer".into());
			if let Some(dir) = layer_dir() {
				env.insert("VK_ADD_LAYER_PATH".into(), dir.display().to_string());
			}
		}

		let dxvk = self.studio.dxvk_version().is_some();
		if dxvk {
			if !self.debug {
				env.insert("DXVK_LOG_LEVEL".into(), "warn".into());
			}
			env.insert("DXVK_LOG_PATH".into(), "none".into());
			env.insert("DXVK_STATE_CACHE_PATH".into(), DIRS.cache.display().to_string());
		}

		pfx.env = env.into_iter().collect();
		if dxvk {
			wine::dxvk::env_override(&mut pfx);
		}
		log::debug!("Using Prefix environment {:?}", pfx.env);
		pfx
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn encode_defaults_empty() {
		assert_eq!(Config::default().encode().unwrap(), "");
	}

	#[test]
	fn encode_diff_roundtrip() {
		let mut cfg = Config::default();
		cfg.debug = true;
		cfg.studio.gamemode = false;
		cfg.studio.webview = String::new();
		cfg.studio.fflags.insert("DFIntFoo".into(), rbxbin::FFlag::Int(960));
		cfg.studio.env.insert("FOO".into(), "1".into());
		let s = cfg.encode().unwrap();
		assert!(s.contains("debug = true"));
		assert!(s.contains("gamemode = false"));
		assert!(s.contains("webview = \"\""));
		assert!(s.contains("DFIntFoo = 960"));
		assert!(!s.contains("renderer"));
		assert_eq!(Config::parse(&s).unwrap(), cfg);
	}

	#[test]
	fn legacy() {
		let cfg = Config::parse("[env]\nA = \"1\"\n[studio]\ndxvk = \"2.3\"\nrenderer = \"D3D11\"\n").unwrap();
		assert_eq!(cfg.studio.env["A"], "1");
		assert!(cfg.env.is_empty());
		assert_eq!(cfg.studio.renderer, "DXVK");
		assert!(Config::parse("[studio]\nrenderer = \"Metal\"\n").is_err());
	}

	#[test]
	fn webview_args() {
		let args = |cfg: &Config| {
			let pfx = cfg.prefix();
			pfx.env.iter().find(|(k, _)| k == "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").unwrap().1.clone()
		};
		let mut cfg = Config::default();
		assert_eq!(args(&cfg), "--in-process-gpu --use-angle=vulkan");
		cfg.studio.desktop = "1920x1080".into();
		assert_eq!(args(&cfg), "--disable-gpu --in-process-gpu --use-angle=vulkan");
		cfg.studio.env.insert("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS".into(), "--foo".into());
		assert_eq!(args(&cfg), "--disable-gpu --in-process-gpu --use-angle=vulkan --foo");
	}

	#[test]
	fn resolutions() {
		assert!(valid_resolution("1920x1080"));
		assert!(valid_resolution("800x600"));
		for bad in ["", "1920", "1920x", "x1080", "1920X1080", "19 20x1080", "0x600", "-1x600", "1920x1080x1"] {
			assert!(!valid_resolution(bad), "{bad}");
		}
		assert!(Config::parse("[studio]\nvirtual_desktop = \"1920x\"\n").is_err());
		assert!(Config::parse("[studio]\nvirtual_desktop = \"1280x720\"\n").is_ok());
		// The old default: still a readable config, used as 1600x900.
		assert!(Config::parse("[studio]\nvirtual_desktop = \"1814x1024\"\n").is_ok());
		assert!(!standard_resolution("1814x1024"));
		assert!(standard_resolution("1920x1080"));
		assert_eq!(desktop_size("1814x1024"), "1600x900");
		assert_eq!(desktop_size("1700x900"), "1600x900");
		assert_eq!(desktop_size("1920x1080"), "1920x1080");
		assert_eq!(desktop_size("100x100"), "640x480");
		assert_eq!(fitting_resolution(3440, 1440 - 120), "1920x1200");
		assert_eq!(fitting_resolution(1920, 1080 - 120), "1600x900");
		assert_eq!(fitting_resolution(1366, 768 - 120), "800x600");
	}

	#[test]
	fn link_settings() {
		let cfg = Config::parse("[link]\nblender_sync = \"save\"\nblender_scale = 0.5\n").unwrap();
		assert_eq!(cfg.link.blender_sync, "save");
		assert!(cfg.link.enabled);
		assert_eq!(cfg.link.port, 13470);
		assert!(Config::parse("[link]\nblender_sync = \"always\"\n").is_err());
		assert!(Config::parse("[link]\nblender_mesh = \"fbx\"\n").is_err());
		assert!(Config::parse("[link]\nblender_scale = 0.0\n").is_err());
		assert!(Config::parse("[link]\nport = 80\n").is_err());
		// Defaults stay out of the file.
		assert!(!Config::default().encode().unwrap().contains("link"));
	}

	#[test]
	fn link_accepts() {
		let mut l = Link::default();
		assert!(l.accepts("live") && l.accepts("save") && l.accepts("manual"));
		l.blender_sync = "save".into();
		assert!(!l.accepts("live") && l.accepts("save") && l.accepts("manual"));
		l.blender_sync = "manual".into();
		assert!(!l.accepts("live") && !l.accepts("save") && l.accepts("manual"));
		l.blender_sync = "off".into();
		assert!(!l.accepts("manual"));
		// Assets are uploaded on every update, so live means on save.
		l.blender_sync = "live".into();
		l.blender_mesh = "asset".into();
		assert_eq!(l.effective_sync(), "save");
		assert!(!l.accepts("live") && l.accepts("save"));
		l.blender_mesh = "editable".into();
		l.enabled = false;
		assert!(!l.accepts("manual"));
		l.enabled = true;
		assert!(!l.accepts("bogus"));
	}

	#[test]
	fn studio_theme_settings() {
		let cfg = Config::parse(
			"[studio_theme]\ncustom = true\nbackground = \"#000000\"\neditor_font = \"JetBrains Mono\"\neditor_font_size = 12\n[studio_theme.syntax]\nKeyword = \"#FF0000\"\n",
		)
		.unwrap();
		assert!(cfg.studio_theme.custom);
		assert_eq!(cfg.studio_theme.syntax["Keyword"], "#FF0000");
		assert!(Config::parse("[studio_theme]\nbackground = \"black\"\n").is_err());
		assert!(Config::parse("[studio_theme.syntax]\nKeyword = \"#FF00\"\n").is_err());
		assert!(Config::parse("[studio_theme]\neditor_font = \"A,B\"\n").is_err());
		assert!(Config::parse("[studio_theme]\noutput_font_size = 200\n").is_err());
		assert!(!Config::default().encode().unwrap().contains("studio_theme"));
	}

	#[test]
	fn winedebug_order() {
		let mut cfg = Config::default();
		cfg.studio.log_source = "debugger".into();
		cfg.studio.env.insert("WINEDEBUG".into(), "+relay".into());
		let pfx = cfg.prefix();
		let d = &pfx.env.iter().find(|(k, _)| k == "WINEDEBUG").unwrap().1;
		assert_eq!(d, "+relay,fixme-all,err-kerberos,err-ntlm,err-combase,warn+seh");
		let o = &pfx.env.iter().find(|(k, _)| k == "WINEDLLOVERRIDES").unwrap().1;
		assert_eq!(o, &format!("dxdiagn,winemenubuilder.exe,mscoree,mshtml=;{}", wine::dxvk::OVERRIDES));
	}
}
