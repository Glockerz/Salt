//! Salt's Studio plugin (data/plugin/SaltLink.lua) and Blender add-on
//! (data/blender/salt_link.py), shipped inside Salt.

use std::path::{Path, PathBuf};

use crate::config::Config;
use crate::dirs::DIRS;

const PLUGIN: &str = include_str!("../../../../data/plugin/SaltLink.lua");
const ADDON: &str = include_str!("../../../../data/blender/salt_link.py");
/// Studio only loads model files from the local plugins folder, so the
/// Luau source goes inside a one-Script .rbxmx, the format Studio's own
/// "Save as Local Plugin" writes.
pub const FILE: &str = "SaltLink.rbxmx";
/// Written by 2.0.12; Studio doesn't load bare .lua files. Removed when found.
const OLD_FILE: &str = "SaltLink.lua";

/// Studio loads local plugins from the Windows user's own profile,
/// C:\users\<name>\AppData\Local\Roblox\Plugins, not from the Local
/// AppData folder Salt redirects to its appdata directory.
pub fn dir() -> PathBuf {
	let users = DIRS.prefixes.join("studio").join("drive_c").join("users");
	profile_in(&users).join("AppData").join("Local").join("Roblox").join("Plugins")
}

/// Wine names the profile after the Unix user; otherwise take the one
/// profile that isn't Public.
fn profile_in(users: &Path) -> PathBuf {
	if let Some(name) = std::env::var_os("USER").filter(|n| !n.is_empty()) {
		let p = users.join(&name);
		if p.is_dir() {
			return p;
		}
	}
	std::fs::read_dir(users)
		.into_iter()
		.flatten()
		.flatten()
		.map(|e| e.path())
		.find(|p| p.is_dir() && p.file_name().is_some_and(|n| n != "Public"))
		.unwrap_or_else(|| users.join(std::env::var_os("USER").unwrap_or_else(|| "user".into())))
}

/// Where 2.0.12 put the plugin, which Studio never read.
fn old_dir() -> PathBuf {
	DIRS.appdata_path.join("Roblox").join("Plugins")
}

pub fn source(port: u16, token: &str) -> String {
	PLUGIN
		.replace("__SALT_PORT__", &port.to_string())
		.replace("__SALT_TOKEN__", token)
		.replace("__SALT_VERSION__", env!("CARGO_PKG_VERSION"))
}

/// The plugin as a Roblox XML model holding one Script.
pub fn model(port: u16, token: &str) -> String {
	// "]]>" would end the CDATA section early; split it across two.
	let src = source(port, token).replace("]]>", "]]]]><![CDATA[>");
	format!(
		"<roblox xmlns:xmime=\"http://www.w3.org/2005/05/xmlmime\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:noNamespaceSchemaLocation=\"http://www.roblox.com/roblox.xsd\" version=\"4\">\n\
		 \t<Item class=\"Script\" referent=\"RBX0\">\n\
		 \t\t<Properties>\n\
		 \t\t\t<string name=\"Name\">SaltLink</string>\n\
		 \t\t\t<ProtectedString name=\"Source\"><![CDATA[{src}]]></ProtectedString>\n\
		 \t\t</Properties>\n\
		 \t</Item>\n\
		 </roblox>\n"
	)
}

pub fn addon() -> String {
	let v: Vec<&str> = env!("CARGO_PKG_VERSION").split('.').collect();
	let tuple = format!("({}, {}, {})", v.first().unwrap_or(&"0"), v.get(1).unwrap_or(&"0"), v.get(2).unwrap_or(&"0"));
	ADDON.replace("(0, 0, 0),  # __SALT_VERSION__", &format!("{tuple},"))
}

/// Puts the plugin in place when Studio Link is on and removes it when
/// it is off. Writes only when it changed, so Studio doesn't reload it.
pub fn sync(cfg: &Config) -> std::io::Result<()> {
	for f in [OLD_FILE, FILE] {
		remove(&old_dir().join(f))?;
	}
	sync_in(&dir(), cfg, super::token)
}

fn remove(path: &Path) -> std::io::Result<()> {
	match std::fs::remove_file(path) {
		Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
		_ => Ok(()),
	}
}

fn sync_in(dir: &Path, cfg: &Config, token: impl FnOnce() -> std::io::Result<String>) -> std::io::Result<()> {
	remove(&dir.join(OLD_FILE))?;
	let path = dir.join(FILE);
	if !cfg.link.enabled {
		return remove(&path);
	}
	let src = model(cfg.link.port, &token()?);
	if std::fs::read_to_string(&path).is_ok_and(|s| s == src) {
		return Ok(());
	}
	std::fs::create_dir_all(dir)?;
	let tmp = path.with_extension("rbxmx.tmp");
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
	fn model_wraps_source() {
		let m = model(4242, "abc123");
		assert!(m.starts_with("<roblox "));
		assert!(m.contains("<Item class=\"Script\""));
		assert!(m.contains("<string name=\"Name\">SaltLink</string>"));
		let body = m.split("<![CDATA[").nth(1).unwrap().rsplit_once("]]></ProtectedString>").unwrap().0;
		assert_eq!(body.replace("]]]]><![CDATA[>", "]]>"), source(4242, "abc123"));
		assert_eq!(m.matches("<![CDATA[").count(), 1 + source(4242, "abc123").matches("]]>").count());
	}

	#[test]
	fn profile_found() {
		let users = std::env::temp_dir().join(format!("salt-users-test-{}", std::process::id()));
		std::fs::create_dir_all(users.join("Public")).unwrap();
		std::fs::create_dir_all(users.join("someone")).unwrap();
		// With USER naming a missing profile, the non-Public one is used.
		let found = profile_in(&users);
		let name = std::env::var("USER").unwrap_or_default();
		if name.is_empty() || !users.join(&name).is_dir() {
			assert_eq!(found, users.join("someone"));
		}
		let _ = std::fs::remove_dir_all(&users);
	}

	#[test]
	fn install_and_remove() {
		let dir = std::env::temp_dir().join(format!("salt-plugin-test-{}", std::process::id()));
		let mut cfg = Config::default();
		std::fs::create_dir_all(&dir).unwrap();
		std::fs::write(dir.join(OLD_FILE), "old").unwrap();
		sync_in(&dir, &cfg, || Ok("k".repeat(32))).unwrap();
		let path = dir.join(FILE);
		assert!(!dir.join(OLD_FILE).exists(), "2.0.12's .lua is removed");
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
