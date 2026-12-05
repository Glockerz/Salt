//! Studio's look: a custom color theme patched into Studio's executable,
//! and the script editor and output fonts.
//!
//! Studio builds the theme of its Qt UI (the window, menus, docks,
//! Properties, Output, the script editor) from two JSON files
//! compiled into RobloxStudioBeta.exe as Qt resources:
//! `:/Platform/Base/QtUI/themes/Foundation{Light,Dark}Theme.json`.
//! A compressed Qt resource is stored as
//!
//! ```text
//! u32 BE size     bytes that follow (the u32 below plus the zlib stream)
//! u32 BE length   uncompressed length
//! zlib stream
//! ```
//!
//! Salt finds both, rewrites their colors and writes them back
//! minified into the same slots, which leaves room to spare. The
//! original bytes of each slot are kept next to the executable, so
//! turning the theme off or changing it always starts from Roblox's.
//!
//! Panels written as built-in Lua plugins (Explorer, the ribbon,
//! Toolbox, Find in Place, the start page) carry their own color tokens
//! in signed, compiled plugin files, which Studio refuses to load once
//! changed; they keep Roblox's colors.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::config::StudioTheme;

const EXE: &str = "RobloxStudioBeta.exe";
const STATE: &str = "RobloxStudioBeta.salt-theme.json";
/// Bumped whenever the same settings would patch differently.
const FORMAT: u32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum Error {
	#[error("{0}")]
	Io(#[from] std::io::Error),
	#[error("theme json: {0}")]
	Json(#[from] serde_json::Error),
	#[error("found {0} theme resources in Studio, expected Light and Dark")]
	NotFound(usize),
	#[error("Studio's theme is already modified but Salt has no backup of it; reinstall this Studio version")]
	NoBackup,
	#[error("the {name} theme compresses to {size} bytes, more than the {cap} it has in Studio")]
	TooLarge { name: String, size: usize, cap: usize },
}

pub type Rgb = [u8; 3];

pub fn parse_color(s: &str) -> Option<Rgb> {
	let h = s.strip_prefix('#')?;
	if h.len() != 6 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
		return None;
	}
	let n = u32::from_str_radix(h, 16).ok()?;
	Some([(n >> 16) as u8, (n >> 8) as u8, n as u8])
}

pub fn format_color(c: Rgb) -> String {
	format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])
}

fn luminance(c: Rgb) -> f32 {
	(0.2126 * c[0] as f32 + 0.7152 * c[1] as f32 + 0.0722 * c[2] as f32) / 255.0
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
	let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round().clamp(0.0, 255.0) as u8;
	[m(a[0], b[0]), m(a[1], b[1]), m(a[2], b[2])]
}

/// `c` moved from `from` to `to` by the same offset per channel.
fn shift(c: Rgb, from: Rgb, to: Rgb) -> Rgb {
	let s = |i: usize| (c[i] as i16 - from[i] as i16 + to[i] as i16).clamp(0, 255) as u8;
	[s(0), s(1), s(2)]
}

/// The colors each of Roblox's themes is built from, as found in
/// version-7f4fdf0456f844a4. A color that isn't listed is kept.
struct Palette {
	/// The panel background everything else is relative to.
	base: Rgb,
	/// Surfaces, raised areas, hover states and borders.
	surfaces: &'static [Rgb],
	/// Body text, then brighter and dimmer text.
	text: &'static [Rgb],
	bright: &'static [Rgb],
	dim: &'static [Rgb],
	/// The blue used for links, selection and buttons, then its darker one.
	accent: Rgb,
	accent_dark: Rgb,
}

const fn rgb(n: u32) -> Rgb {
	[(n >> 16) as u8, (n >> 8) as u8, n as u8]
}

const DARK: Palette = Palette {
	base: rgb(0x191A1F),
	surfaces: &[rgb(0x121215), rgb(0x202227), rgb(0x272930), rgb(0x353741), rgb(0x494D5A)],
	text: &[rgb(0xBCBEC8)],
	bright: &[rgb(0xE6E7EA)],
	dim: &[rgb(0x6A6F81)],
	accent: rgb(0x528BFF),
	accent_dark: rgb(0x335FFF),
};

const LIGHT: Palette = Palette {
	base: rgb(0xFFFFFF),
	surfaces: &[rgb(0xF7F7F8), rgb(0xEEEFF1), rgb(0xE6E7EA), rgb(0xD5D7DD)],
	text: &[rgb(0x000000)],
	bright: &[rgb(0x191A1F), rgb(0x202227)],
	dim: &[rgb(0x6A6F81)],
	accent: rgb(0x528BFF),
	accent_dark: rgb(0x335FFF),
};

/// The script editor's color keys, in the order Studio lists them, with
/// the dark theme's default for each in version-7f4fdf0456f844a4. The
/// defaults are only shown in Salt's settings; Studio's own are used.
pub const SYNTAX: &[(&str, Rgb)] = &[
	("Default", rgb(0xBCBEC8)),
	("Operator", rgb(0xBCBEC8)),
	("Number", rgb(0xF2BA2A)),
	("String", rgb(0x8EE9B6)),
	("Comment", rgb(0x6A6F81)),
	("Keyword", rgb(0xEB7973)),
	("LuauKeyword", rgb(0xEB7973)),
	("Builtin", rgb(0x8FB4FF)),
	("Method", rgb(0xFAE4AA)),
	("Property", rgb(0x70A0FF)),
	("Nil", rgb(0xF2BA2A)),
	("Bool", rgb(0xF2BA2A)),
	("Function", rgb(0xEB7973)),
	("FunctionName", rgb(0xFAE4AA)),
	("Local", rgb(0xEB7973)),
	("Self", rgb(0xEB7973)),
	("TODO", rgb(0x6A6F81)),
	("Bracket", rgb(0xBCBEC8)),
	("SelectionText", rgb(0xFFFFFF)),
	("SelectionBackground", rgb(0x13235D)),
	("FindSelectionBackground", rgb(0x976C00)),
	("MatchingWordBackground", rgb(0x494D5A)),
	("ActiveLine", rgb(0x353741)),
	("Whitespace", rgb(0x494D5A)),
	("Ruler", rgb(0x6A6F81)),
	("Warning", rgb(0xF57630)),
	("Error", rgb(0xDF281F)),
	("Hint", rgb(0x335FFF)),
	("Info", rgb(0x494D5A)),
];

/// Roblox's dark theme colors, shown for settings that are unset.
pub const DEFAULT_BACKGROUND: Rgb = DARK.base;
pub const DEFAULT_TEXT: Rgb = rgb(0xBCBEC8);
pub const DEFAULT_ACCENT: Rgb = DARK.accent;
pub const DEFAULT_EDITOR_BACKGROUND: Rgb = rgb(0x202227);

/// The old-to-new color map for a theme.
fn color_map(theme: &StudioTheme, pal: &Palette) -> BTreeMap<Rgb, Rgb> {
	let mut map = BTreeMap::new();
	let base = parse_color(&theme.background).unwrap_or(pal.base);
	map.insert(pal.base, base);
	for &s in pal.surfaces {
		map.insert(s, shift(s, pal.base, base));
	}
	if let Some(text) = parse_color(&theme.text) {
		for &t in pal.text {
			map.insert(t, text);
		}
		let white = if luminance(base) < 0.5 { [255; 3] } else { [0; 3] };
		for &t in pal.bright {
			map.insert(t, mix(text, white, 0.5));
		}
		for &t in pal.dim {
			map.insert(t, mix(text, base, 0.45));
		}
	}
	if let Some(accent) = parse_color(&theme.accent) {
		map.insert(pal.accent, accent);
		map.insert(pal.accent_dark, mix(accent, [0; 3], 0.2));
	}
	map
}

/// Replaces every color string in `v`: "#RRGGBB", or Qt's "#AARRGGBB"
/// with its alpha kept.
fn remap(v: &mut Value, map: &BTreeMap<Rgb, Rgb>) {
	match v {
		Value::String(s) => {
			let (alpha, rgb) = match s.len() {
				7 => ("", &s[1..]),
				9 => (&s[1..3], &s[3..]),
				_ => return,
			};
			if !s.starts_with('#') || !s[1..].bytes().all(|b| b.is_ascii_hexdigit()) {
				return;
			}
			let Some(c) = parse_color(&format!("#{rgb}")) else { return };
			if let Some(&n) = map.get(&c) {
				*s = format!("#{}{}", alpha.to_ascii_uppercase(), &format_color(n)[1..]);
			}
		}
		Value::Array(a) => a.iter_mut().for_each(|v| remap(v, map)),
		Value::Object(o) => o.values_mut().for_each(|v| remap(v, map)),
		_ => {}
	}
}

/// Builds the custom theme from one of Roblox's.
fn build(mut json: Value, theme: &StudioTheme, pal: &Palette) -> Value {
	remap(&mut json, &color_map(theme, pal));
	if let Some(presets) = json.get_mut("Presets").and_then(Value::as_object_mut) {
		for preset in presets.values_mut().filter_map(Value::as_object_mut) {
			if let Some(c) = parse_color(&theme.editor_background) {
				preset.insert("Background".into(), format_color(c).into());
			}
			for (k, v) in &theme.syntax {
				if let Some(c) = parse_color(v) {
					preset.insert(k.clone(), format_color(c).into());
				}
			}
		}
	}
	json
}

/// Whether the theme is built from Roblox's light theme.
fn light(theme: &StudioTheme) -> bool {
	parse_color(&theme.background).is_some_and(|c| luminance(c) >= 0.5)
}

// ---- Qt resources --------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Slot {
	/// Offset of the resource's size field.
	offset: usize,
	/// "Light" or "Dark".
	name: String,
	/// The slot's bytes as Roblox shipped them, size field included.
	original: String,
}

impl Slot {
	fn original(&self) -> Option<Vec<u8>> {
		let s = self.original.as_bytes();
		if !s.len().is_multiple_of(2) {
			return None;
		}
		s.chunks(2)
			.map(|p| u8::from_str_radix(std::str::from_utf8(p).ok()?, 16).ok())
			.collect()
	}
}

#[derive(Debug, Serialize, Deserialize)]
struct State {
	exe_len: usize,
	slots: Vec<Slot>,
	/// Digest of the theme that is in the executable.
	applied: String,
}

fn be32(d: &[u8], at: usize) -> usize {
	u32::from_be_bytes([d[at], d[at + 1], d[at + 2], d[at + 3]]) as usize
}

/// Decompresses the resource whose size field is at `at`.
fn read_resource(d: &[u8], at: usize) -> Option<Vec<u8>> {
	let size = be32(d, at);
	let len = be32(d, at + 4);
	if size <= 4 || at + 4 + size > d.len() || !(16..=8 << 20).contains(&len) {
		return None;
	}
	let mut out = Vec::with_capacity(len);
	flate2::read::ZlibDecoder::new(&d[at + 8..at + 4 + size])
		.take(len as u64 + 1)
		.read_to_end(&mut out)
		.ok()?;
	(out.len() == len).then_some(out)
}

/// The theme JSON at `at`, if that is one: its name and contents.
fn read_theme(d: &[u8], at: usize) -> Option<(String, Vec<u8>)> {
	let raw = read_resource(d, at)?;
	if raw.first() != Some(&b'{') {
		return None;
	}
	let json: Value = serde_json::from_slice(&raw).ok()?;
	if json.get("Presets").is_none() || json.get("Colors").is_none() {
		return None;
	}
	let name = json.get("Name")?.as_str()?.to_owned();
	matches!(name.as_str(), "Light" | "Dark").then_some((name, raw))
}

/// Finds the Light and Dark theme resources.
fn find(d: &[u8]) -> Result<Vec<Slot>, Error> {
	let mut slots = Vec::new();
	for i in 8..d.len().saturating_sub(2) {
		// A zlib header: deflate, and a check value making it a multiple of 31.
		if d[i] != 0x78 || !(0x7800 | d[i + 1] as u32).is_multiple_of(31) {
			continue;
		}
		let at = i - 8;
		let Some((name, raw)) = read_theme(d, at) else { continue };
		// Salt writes its themes minified; Roblox's are indented.
		if !raw.starts_with(b"{\n") {
			return Err(Error::NoBackup);
		}
		let size = be32(d, at);
		let original = d[at..at + 4 + size].iter().map(|b| format!("{b:02x}")).collect();
		log::debug!("Found Studio theme name={name} offset={at:#x} size={size}");
		slots.push(Slot { offset: at, name, original });
	}
	let mut names: Vec<&str> = slots.iter().map(|s| s.name.as_str()).collect();
	names.sort();
	if names != ["Dark", "Light"] {
		return Err(Error::NotFound(slots.len()));
	}
	Ok(slots)
}

/// Encodes `json` as a compressed resource that fits in `cap` bytes
/// (size field included), padded with zeros to fill them.
fn encode(name: &str, json: &Value, cap: usize) -> Result<Vec<u8>, Error> {
	use std::io::Write;
	let raw = serde_json::to_vec(json)?;
	let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
	z.write_all(&raw)?;
	let z = z.finish()?;
	let size = 4 + z.len();
	if 4 + size > cap {
		return Err(Error::TooLarge { name: name.into(), size: 4 + size, cap });
	}
	let mut out = Vec::with_capacity(cap);
	out.extend_from_slice(&(size as u32).to_be_bytes());
	out.extend_from_slice(&(raw.len() as u32).to_be_bytes());
	out.extend_from_slice(&z);
	out.resize(cap, 0);
	Ok(out)
}

impl StudioTheme {
	/// Identifies what the theme settings patch into Studio.
	fn digest(&self) -> String {
		let key = serde_json::json!([
			FORMAT,
			self.background,
			self.text,
			self.accent,
			self.editor_background,
			self.syntax
		]);
		Sha256::digest(key.to_string().as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
	}
}

/// Patches `data` (the executable) with the theme, or back to Roblox's
/// with `None`.
fn patch(data: &mut [u8], slots: &[Slot], theme: Option<&StudioTheme>) -> Result<(), Error> {
	let mut originals = Vec::new();
	for s in slots {
		let o = s.original().ok_or(Error::NoBackup)?;
		if s.offset + o.len() > data.len() {
			return Err(Error::NoBackup);
		}
		originals.push(o);
	}
	let Some(theme) = theme else {
		for (s, o) in slots.iter().zip(&originals) {
			data[s.offset..s.offset + o.len()].copy_from_slice(o);
		}
		return Ok(());
	};
	let (from, pal) = if light(theme) { ("Light", &LIGHT) } else { ("Dark", &DARK) };
	let i = slots.iter().position(|s| s.name == from).ok_or(Error::NotFound(slots.len()))?;
	let (_, raw) = read_theme(&originals[i], 0).ok_or(Error::NoBackup)?;
	let built = build(serde_json::from_slice(&raw)?, theme, pal);
	for (s, o) in slots.iter().zip(&originals) {
		// Each slot keeps its own name, so Studio's Light and Dark
		// settings both show the custom theme.
		let mut json = built.clone();
		json["Name"] = s.name.clone().into();
		let bytes = encode(&s.name, &json, o.len())?;
		data[s.offset..s.offset + o.len()].copy_from_slice(&bytes);
	}
	Ok(())
}

fn read_state(path: &Path, exe_len: u64) -> Option<State> {
	let s: State = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
	(s.exe_len as u64 == exe_len).then_some(s)
}

/// Writes `data` over `path` without touching a Studio that runs it.
fn replace(path: &Path, data: &[u8]) -> std::io::Result<()> {
	let tmp: PathBuf = path.with_extension("exe.salt-tmp");
	std::fs::write(&tmp, data)?;
	if let Ok(m) = std::fs::metadata(path) {
		let _ = std::fs::set_permissions(&tmp, m.permissions());
	}
	std::fs::rename(&tmp, path)
}

/// Brings the Studio installation in `dir` to the configured theme.
/// Returns whether the executable changed.
pub fn apply_theme(theme: &StudioTheme, dir: &Path) -> Result<bool, Error> {
	let exe = dir.join(EXE);
	let state_path = dir.join(STATE);
	let want = theme.custom.then(|| theme.digest());
	let len = std::fs::metadata(&exe)?.len();
	let state = read_state(&state_path, len);
	match (&state, &want) {
		(None, None) => return Ok(false),
		(Some(s), Some(w)) if &s.applied == w => return Ok(false),
		_ => {}
	}

	let mut data = std::fs::read(&exe)?;
	// The saved slots are only trusted if they still hold a theme:
	// Roblox's, or one Salt wrote.
	let slots = match state {
		Some(s) if s.slots.iter().all(|sl| read_resource(&data, sl.offset).is_some()) => s.slots,
		_ if want.is_none() => {
			let _ = std::fs::remove_file(&state_path);
			return Ok(false);
		}
		_ => find(&data)?,
	};
	patch(&mut data, &slots, want.as_ref().map(|_| theme))?;
	replace(&exe, &data)?;
	match want {
		Some(applied) => {
			let s = State { exe_len: data.len(), slots, applied };
			std::fs::write(&state_path, serde_json::to_vec(&s)?)?;
			log::info!("Applied Studio theme background={} text={} accent={}", theme.background, theme.text, theme.accent);
		}
		None => {
			std::fs::remove_file(&state_path)?;
			log::info!("Restored Studio's own theme");
		}
	}
	Ok(true)
}

// ---- Fonts ---------------------------------------------------------

fn xml_escape(s: &str) -> String {
	s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Sets the family and size of a Qt font string
/// ("Family,size,pixels,hint,weight,..."), keeping the rest.
fn set_qfont(current: &str, family: &str, size: u32) -> String {
	let mut parts: Vec<String> = current.split(',').map(str::to_owned).collect();
	if parts.len() < 10 {
		// Qt 5's QFont::toString for a regular font.
		parts = "Arial,10,-1,5,50,0,0,0,0,0".split(',').map(str::to_owned).collect();
	}
	if !family.is_empty() {
		parts[0] = xml_escape(family);
	}
	if size > 0 {
		parts[1] = size.to_string();
	}
	parts.join(",")
}

/// Replaces the `<QFont name="NAME">` value in Studio's settings.
fn set_font_setting(xml: &str, name: &str, family: &str, size: u32) -> Option<String> {
	let open = format!("<QFont name=\"{name}\">");
	let start = xml.find(&open)? + open.len();
	let end = start + xml[start..].find("</QFont>")?;
	Some(format!("{}{}{}", &xml[..start], set_qfont(&xml[start..end], family, size), &xml[end..]))
}

/// Writes the configured fonts into Studio's settings files. Studio
/// rewrites them when it exits, so this runs before it starts; a file
/// that doesn't exist yet is created by Studio's first run.
pub fn apply_fonts(theme: &StudioTheme, roblox: &Path) -> std::io::Result<()> {
	let fonts = [
		("Font", &theme.editor_font, theme.editor_font_size),
		("Output Font", &theme.output_font, theme.output_font_size),
		("CommandBarFont", &theme.output_font, theme.output_font_size),
	];
	if fonts.iter().all(|(_, f, s)| f.is_empty() && *s == 0) {
		return Ok(());
	}
	let entries = match std::fs::read_dir(roblox) {
		Ok(e) => e,
		Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
		Err(e) => return Err(e),
	};
	for e in entries.flatten() {
		let name = e.file_name().to_string_lossy().into_owned();
		if !(name.starts_with("GlobalSettings_") && name.ends_with(".xml")) {
			continue;
		}
		let path = e.path();
		let orig = std::fs::read_to_string(&path)?;
		let mut xml = orig.clone();
		for (setting, family, size) in fonts {
			if family.is_empty() && size == 0 {
				continue;
			}
			match set_font_setting(&xml, setting, family, size) {
				Some(x) => xml = x,
				None => log::warn!("Studio setting {setting} not found in {name}"),
			}
		}
		if xml != orig {
			let tmp = path.with_extension("xml.salt-tmp");
			std::fs::write(&tmp, &xml)?;
			std::fs::rename(&tmp, &path)?;
			log::info!("Set Studio fonts in {name}");
		}
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	fn theme_json(name: &str) -> Value {
		serde_json::json!({
			"Name": name,
			"Presets": {
				"RobloxDefault": {"Default": "#BCBEC8", "Background": "#202227", "Keyword": "#EB7973"},
				"Custom": {"Background": "#202227"}
			},
			"Colors": [{"MainBackground": {"Default": "#191A1F"}}],
			"Menu": {"shadow": "#4D191A1F", "icon": "qrc:/x.png", "opacity": 0.3},
			"Text": {"Primary": "#E6E7EA", "Secondary": "#6A6F81", "TextLink": "#528BFF"}
		})
	}

	/// Lays out resources the way rcc does, with filler around them.
	fn exe_with(themes: &[Value]) -> (Vec<u8>, Vec<usize>) {
		use std::io::Write;
		let mut d = vec![0x78u8; 64];
		let mut at = Vec::new();
		for t in themes {
			let raw = serde_json::to_string_pretty(t).unwrap().replace("  ", "    ");
			let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
			z.write_all(raw.as_bytes()).unwrap();
			let z = z.finish().unwrap();
			at.push(d.len());
			d.extend_from_slice(&((4 + z.len()) as u32).to_be_bytes());
			d.extend_from_slice(&(raw.len() as u32).to_be_bytes());
			d.extend_from_slice(&z);
			d.extend_from_slice(&[0x9c, 0x78, 0x01]);
		}
		(d, at)
	}

	fn theme() -> StudioTheme {
		StudioTheme { custom: true, background: "#000000".into(), ..Default::default() }
	}

	#[test]
	fn colors() {
		assert_eq!(parse_color("#0A0b0C"), Some([10, 11, 12]));
		assert_eq!(parse_color("0A0B0C"), None);
		assert_eq!(parse_color("#0A0B0"), None);
		assert_eq!(parse_color("#GG0000"), None);
		assert_eq!(format_color([1, 255, 16]), "#01FF10");
		assert_eq!(shift(rgb(0x202227), DARK.base, [0; 3]), rgb(0x070808));
		assert_eq!(shift(rgb(0x121215), DARK.base, [0; 3]), [0; 3]);
	}

	#[test]
	fn builds_oled() {
		let mut t = theme();
		t.syntax.insert("Keyword".into(), "#FF0000".into());
		let j = build(theme_json("Dark"), &t, &DARK);
		assert_eq!(j["Colors"][0]["MainBackground"]["Default"], "#000000");
		assert_eq!(j["Presets"]["RobloxDefault"]["Background"], "#070808");
		assert_eq!(j["Presets"]["RobloxDefault"]["Keyword"], "#FF0000");
		assert_eq!(j["Presets"]["Custom"]["Keyword"], "#FF0000");
		// Alpha is kept, other values are untouched.
		assert_eq!(j["Menu"]["shadow"], "#4D000000");
		assert_eq!(j["Menu"]["icon"], "qrc:/x.png");
		// No text color set: text keeps Roblox's.
		assert_eq!(j["Text"]["Primary"], "#E6E7EA");

		t.text = "#FFFFFF".into();
		t.accent = "#FF8800".into();
		t.editor_background = "#101010".into();
		let j = build(theme_json("Dark"), &t, &DARK);
		assert_eq!(j["Presets"]["RobloxDefault"]["Default"], "#FFFFFF");
		assert_eq!(j["Presets"]["RobloxDefault"]["Background"], "#101010");
		assert_eq!(j["Text"]["TextLink"], "#FF8800");
		assert_eq!(j["Text"]["Secondary"], format_color(mix([255; 3], [0; 3], 0.45)));
	}

	#[test]
	fn finds_and_patches() {
		let (mut d, at) = exe_with(&[theme_json("Light"), theme_json("Dark")]);
		let orig = d.clone();
		let slots = find(&d).unwrap();
		assert_eq!(slots.iter().map(|s| s.offset).collect::<Vec<_>>(), at);

		patch(&mut d, &slots, Some(&theme())).unwrap();
		assert_eq!(d.len(), orig.len());
		for s in &slots {
			let (name, raw) = read_theme(&d, s.offset).unwrap();
			assert_eq!(name, s.name);
			let j: Value = serde_json::from_slice(&raw).unwrap();
			assert_eq!(j["Colors"][0]["MainBackground"]["Default"], "#000000");
		}
		// Patched themes aren't taken for Roblox's.
		assert!(matches!(find(&d), Err(Error::NoBackup)));

		patch(&mut d, &slots, None).unwrap();
		assert_eq!(d, orig);
	}

	/// Against a real Studio, in memory:
	/// SALT_STUDIO_EXE=.../RobloxStudioBeta.exe cargo test real_studio -- --ignored
	#[test]
	#[ignore]
	fn real_studio() {
		let mut d = std::fs::read(std::env::var("SALT_STUDIO_EXE").unwrap()).unwrap();
		let t = std::time::Instant::now();
		let slots = find(&d).unwrap();
		eprintln!("found {} in {:?}", slots.len(), t.elapsed());
		let mut t = theme();
		t.text = "#FFFFFF".into();
		t.accent = "#FF8800".into();
		patch(&mut d, &slots, Some(&t)).unwrap();
		for s in &slots {
			let (name, raw) = read_theme(&d, s.offset).unwrap();
			let j: Value = serde_json::from_slice(&raw).unwrap();
			eprintln!("{name}: {} bytes, slot {}", raw.len(), s.original.len() / 2);
			assert_eq!(j["Colors"][0]["MainBackground"]["Default"], "#000000");
		}
		t.background = "#F0F0F0".into();
		patch(&mut d, &slots, Some(&t)).unwrap();
	}

	#[test]
	fn needs_both_themes() {
		let (d, _) = exe_with(&[theme_json("Dark")]);
		assert!(matches!(find(&d), Err(Error::NotFound(1))));
	}

	#[test]
	fn applies_to_a_directory() {
		let dir = std::env::temp_dir().join(format!("salt-skin-{}", std::process::id()));
		std::fs::create_dir_all(&dir).unwrap();
		let (d, _) = exe_with(&[theme_json("Light"), theme_json("Dark")]);
		std::fs::write(dir.join(EXE), &d).unwrap();

		let mut t = theme();
		assert!(apply_theme(&t, &dir).unwrap());
		assert!(!apply_theme(&t, &dir).unwrap(), "already applied");
		t.background = "#102030".into();
		assert!(apply_theme(&t, &dir).unwrap(), "changed from the original, not the patch");
		t.custom = false;
		assert!(apply_theme(&t, &dir).unwrap());
		assert_eq!(std::fs::read(dir.join(EXE)).unwrap(), d);
		assert!(!dir.join(STATE).exists());
		assert!(!apply_theme(&t, &dir).unwrap());
		std::fs::remove_dir_all(&dir).unwrap();
	}

	#[test]
	fn fonts() {
		assert_eq!(set_qfont("Fira Mono,10,-1,5,50,0,0,0,0,0", "JetBrains Mono", 12), "JetBrains Mono,12,-1,5,50,0,0,0,0,0");
		assert_eq!(set_qfont("Fira Mono,10,-1,5,50,0,0,0,0,0", "", 14), "Fira Mono,14,-1,5,50,0,0,0,0,0");
		assert_eq!(set_qfont("bad", "A&B", 0), "A&amp;B,10,-1,5,50,0,0,0,0,0");
		let xml = "<a><QFont name=\"Font\">Fira Mono,10,-1,5,50,0,0,0,0,0</QFont>\n<QFont name=\"Output Font\">X,9,-1,5,50,0,0,0,0,0</QFont></a>";
		let x = set_font_setting(xml, "Font", "Iosevka", 11).unwrap();
		assert!(x.contains("\"Font\">Iosevka,11,"));
		assert!(x.contains("\"Output Font\">X,9,"));
		assert!(set_font_setting(xml, "Missing", "A", 1).is_none());
	}
}
