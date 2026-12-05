//! Salt's Studio plugin (data/plugin/SaltLink.lua) and Blender add-on
//! (data/blender/salt_link.py), shipped inside Salt.

use std::path::{Path, PathBuf};

use crate::config::Config;
use crate::dirs::DIRS;

const PLUGIN: &str = include_str!("../../../../data/plugin/SaltLink.lua");
const ADDON: &str = include_str!("../../../../data/blender/salt_link.py");
pub const FILE: &str = "SaltLink.lua";

/// Studio loads local plugins from %LOCALAPPDATA%\Roblox\Plugins, and
/// Salt points Local AppData at its appdata directory.
pub fn dir() -> PathBuf {
	DIRS.appdata_path.join("Roblox").join("Plugins")
}

pub fn source(port: u16, token: &str) -> String {
	PLUGIN
		.replace("__SALT_PORT__", &port.to_string())
		.replace("__SALT_TOKEN__", token)
		.replace("__SALT_VERSION__", env!("CARGO_PKG_VERSION"))
}

pub fn addon() -> String {
	let v: Vec<&str> = env!("CARGO_PKG_VERSION").split('.').collect();
	let tuple = format!("({}, {}, {})", v.first().unwrap_or(&"0"), v.get(1).unwrap_or(&"0"), v.get(2).unwrap_or(&"0"));
	ADDON.replace("(0, 0, 0),  # __SALT_VERSION__", &format!("{tuple},"))
}

/// Puts the plugin in place when Studio Link is on and removes it when
/// it is off. Writes only when it changed, so Studio doesn't reload it.
pub fn sync(cfg: &Config) -> std::io::Result<()> {
	sync_in(&dir(), cfg, super::token)
}

fn sync_in(dir: &Path, cfg: &Config, token: impl FnOnce() -> std::io::Result<String>) -> std::io::Result<()> {
	let path = dir.join(FILE);
	if !cfg.link.enabled {
		return match std::fs::remove_file(&path) {
			Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
			_ => Ok(()),
		};
	}
	let src = source(cfg.link.port, &token()?);
	if std::fs::read_to_string(&path).is_ok_and(|s| s == src) {
		return Ok(());
	}
	std::fs::create_dir_all(dir)?;
	let tmp = path.with_extension("lua.tmp");
	std::fs::write(&tmp, &src)?;
	std::fs::rename(tmp, &path)?;
	log::info!("Installed Studio plugin {}", path.display());
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn placeholders_filled() {
		let s = source(4242, "abc123");
		assert!(s.contains("4242"));
		assert!(s.contains("\"abc123\""));
		assert!(!s.contains("__SALT_"));
		let a = addon();
		assert!(!a.contains("__SALT_VERSION__"));
		assert!(a.contains(&format!("\"version\": ({},", env!("CARGO_PKG_VERSION").split('.').next().unwrap())));
	}

	#[test]
	fn install_and_remove() {
		let dir = std::env::temp_dir().join(format!("salt-plugin-test-{}", std::process::id()));
		let mut cfg = Config::default();
		sync_in(&dir, &cfg, || Ok("k".repeat(32))).unwrap();
		let path = dir.join(FILE);
		let first = std::fs::metadata(&path).unwrap().modified().unwrap();
		std::thread::sleep(std::time::Duration::from_millis(20));
		sync_in(&dir, &cfg, || Ok("k".repeat(32))).unwrap();
		assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), first, "unchanged: not rewritten");
		cfg.link.enabled = false;
		sync_in(&dir, &cfg, || Ok("k".repeat(32))).unwrap();
		assert!(!path.exists());
		sync_in(&dir, &cfg, || Ok("k".repeat(32))).unwrap();
		let _ = std::fs::remove_dir_all(&dir);
	}
}
