//! Captures Roblox Studio's window for `salt_screenshot`.
//!
//! Studio runs through Wine, so its windows are X11 windows (under
//! XWayland on Wayland desktops). This speaks just enough of the X11
//! protocol to find the window by title and read its pixels, then
//! encodes a PNG, without new dependencies or helper programs (Salt's
//! Flatpak runtime has neither xwd nor ImageMagick).

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

pub struct Shot {
	pub png: Vec<u8>,
	pub width: u32,
	pub height: u32,
	pub title: String,
}

/// Window titles that are Studio's: its own windows, and Salt's Wine
/// virtual desktops (named RobloxStudio, RobloxStudio2, ...).
fn is_studio(title: &str) -> bool {
	title.contains("Roblox Studio") || title.starts_with("RobloxStudio")
}

/// The display number in `$DISPLAY` (":0", ":1.0", "unix:2").
pub fn display_number(display: &str) -> Option<u32> {
	let (host, rest) = display.rsplit_once(':')?;
	if !host.is_empty() && host != "unix" {
		return None;
	}
	rest.split('.').next()?.parse().ok()
}

/// The MIT-MAGIC-COOKIE-1 for display `n` in an Xauthority file.
pub fn find_cookie(data: &[u8], n: u32) -> Option<Vec<u8>> {
	let mut p = 0;
	let field = |p: &mut usize| -> Option<Vec<u8>> {
		let len = u16::from_be_bytes(data.get(*p..*p + 2)?.try_into().ok()?) as usize;
		let v = data.get(*p + 2..*p + 2 + len)?.to_vec();
		*p += 2 + len;
		Some(v)
	};
	let num = n.to_string();
	let mut fallback = None;
	while p + 2 <= data.len() {
		p += 2; // family
		let (_addr, number, name, cookie) = (field(&mut p)?, field(&mut p)?, field(&mut p)?, field(&mut p)?);
		if name != b"MIT-MAGIC-COOKIE-1" {
			continue;
		}
		if number == num.as_bytes() {
			return Some(cookie);
		}
		if number.is_empty() {
			fallback = Some(cookie);
		}
	}
	fallback
}

fn pad(n: usize) -> usize {
	(4 - n % 4) % 4
}

struct X11 {
	s: UnixStream,
	seq: u16,
	root: u32,
	/// Bits per pixel for each depth.
	formats: Vec<(u8, u8)>,
	lsb_first: bool,
}

fn rd16(b: &[u8], o: usize) -> u16 {
	u16::from_le_bytes([b[o], b[o + 1]])
}
fn rd32(b: &[u8], o: usize) -> u32 {
	u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

impl X11 {
	fn connect() -> Result<X11, String> {
		let display = std::env::var("DISPLAY").map_err(|_| "no X11 display (DISPLAY is unset)".to_owned())?;
		let n = display_number(&display).ok_or_else(|| format!("unsupported DISPLAY {display}"))?;
		let s = UnixStream::connect(format!("/tmp/.X11-unix/X{n}")).map_err(|e| format!("X11 display :{n}: {e}"))?;
		s.set_read_timeout(Some(Duration::from_secs(10))).ok();
		let auth = std::env::var_os("XAUTHORITY")
			.map(std::path::PathBuf::from)
			.or_else(|| std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(".Xauthority")))
			.and_then(|p| std::fs::read(p).ok())
			.and_then(|d| find_cookie(&d, n));
		let (name, cookie): (&[u8], Vec<u8>) = match &auth {
			Some(c) => (b"MIT-MAGIC-COOKIE-1", c.clone()),
			None => (b"", Vec::new()),
		};
		let mut req = vec![b'l', 0, 11, 0, 0, 0];
		req.extend((name.len() as u16).to_le_bytes());
		req.extend((cookie.len() as u16).to_le_bytes());
		req.extend([0, 0]);
		req.extend(name);
		req.extend(vec![0; pad(name.len())]);
		req.extend(&cookie);
		req.extend(vec![0; pad(cookie.len())]);
		let mut x = X11 {
			s,
			seq: 0,
			root: 0,
			formats: Vec::new(),
			lsb_first: true,
		};
		x.s.write_all(&req).map_err(|e| e.to_string())?;
		let mut head = [0u8; 8];
		x.s.read_exact(&mut head).map_err(|e| format!("X11 setup: {e}"))?;
		let mut body = vec![0u8; rd16(&head, 6) as usize * 4];
		x.s.read_exact(&mut body).map_err(|e| format!("X11 setup: {e}"))?;
		if head[0] != 1 {
			let reason = String::from_utf8_lossy(body.get(..head[1] as usize).unwrap_or_default()).into_owned();
			return Err(format!("X11 refused the connection: {}", reason.trim()));
		}
		let vendor = rd16(&body, 16) as usize;
		let (screens, nformats) = (body[20], body[21] as usize);
		x.lsb_first = body[22] == 0;
		let mut o = 32 + vendor + pad(vendor);
		for _ in 0..nformats {
			x.formats.push((body[o], body[o + 1]));
			o += 8;
		}
		if screens == 0 || body.len() < o + 40 {
			return Err("X11: no screens".into());
		}
		x.root = rd32(&body, o);
		Ok(x)
	}

	fn request(&mut self, mut req: Vec<u8>) -> Result<u16, String> {
		while req.len() % 4 != 0 {
			req.push(0);
		}
		let units = (req.len() / 4) as u16;
		req[2..4].copy_from_slice(&units.to_le_bytes());
		self.s.write_all(&req).map_err(|e| e.to_string())?;
		self.seq = self.seq.wrapping_add(1);
		Ok(self.seq)
	}

	/// Waits for the reply to request `seq`; events are skipped.
	fn reply(&mut self, seq: u16) -> Result<Vec<u8>, String> {
		loop {
			let mut head = [0u8; 32];
			self.s.read_exact(&mut head).map_err(|e| format!("X11: {e}"))?;
			match head[0] {
				0 if rd16(&head, 2) == seq => return Err(format!("X11 error {}", head[1])),
				0 => continue,
				1 => {
					let extra = rd32(&head, 4) as usize * 4;
					let mut out = head.to_vec();
					if extra > 0 {
						out.resize(32 + extra, 0);
						self.s.read_exact(&mut out[32..]).map_err(|e| format!("X11: {e}"))?;
					}
					if rd16(&out, 2) == seq {
						return Ok(out);
					}
				}
				_ => continue,
			}
		}
	}

	fn call(&mut self, req: Vec<u8>) -> Result<Vec<u8>, String> {
		let seq = self.request(req)?;
		self.reply(seq)
	}

	fn atom(&mut self, name: &str) -> Result<u32, String> {
		let mut r = vec![16, 0, 0, 0];
		r.extend((name.len() as u16).to_le_bytes());
		r.extend([0, 0]);
		r.extend(name.as_bytes());
		Ok(rd32(&self.call(r)?, 8))
	}

	/// Property value bytes, or None if unset.
	fn property(&mut self, win: u32, prop: u32) -> Result<Option<Vec<u8>>, String> {
		let mut r = vec![20, 0, 0, 0];
		r.extend(win.to_le_bytes());
		r.extend(prop.to_le_bytes());
		r.extend(0u32.to_le_bytes());
		r.extend(0u32.to_le_bytes());
		r.extend(65536u32.to_le_bytes());
		let rep = self.call(r)?;
		let format = rep[1] as usize;
		if rd32(&rep, 8) == 0 || format == 0 {
			return Ok(None);
		}
		let n = rd32(&rep, 16) as usize * (format / 8);
		Ok(rep.get(32..32 + n).map(<[u8]>::to_vec))
	}

	fn children(&mut self, win: u32) -> Result<Vec<u32>, String> {
		let mut r = vec![15, 0, 0, 0];
		r.extend(win.to_le_bytes());
		let rep = self.call(r)?;
		let n = rd16(&rep, 16) as usize;
		Ok((0..n).map(|i| rd32(&rep, 32 + i * 4)).collect())
	}

	fn viewable(&mut self, win: u32) -> bool {
		let mut r = vec![3, 0, 0, 0];
		r.extend(win.to_le_bytes());
		self.call(r).is_ok_and(|rep| rep.get(26) == Some(&2))
	}

	/// (width, height) of a window.
	fn geometry(&mut self, win: u32) -> Result<(u16, u16), String> {
		let mut r = vec![14, 0, 0, 0];
		r.extend(win.to_le_bytes());
		let rep = self.call(r)?;
		Ok((rd16(&rep, 16), rd16(&rep, 18)))
	}

	/// The window's position on the root window.
	fn origin(&mut self, win: u32) -> Result<(i16, i16), String> {
		let mut r = vec![40, 0, 0, 0];
		r.extend(win.to_le_bytes());
		r.extend(self.root.to_le_bytes());
		r.extend([0, 0, 0, 0]);
		let rep = self.call(r)?;
		Ok((rd16(&rep, 12) as i16, rd16(&rep, 14) as i16))
	}

	/// ZPixmap pixels of a rectangle of `win`: (depth, data).
	fn image(&mut self, win: u32, x: i16, y: i16, w: u16, h: u16) -> Result<(u8, Vec<u8>), String> {
		let mut r = vec![73, 2, 0, 0];
		r.extend(win.to_le_bytes());
		r.extend(x.to_le_bytes());
		r.extend(y.to_le_bytes());
		r.extend(w.to_le_bytes());
		r.extend(h.to_le_bytes());
		r.extend(u32::MAX.to_le_bytes());
		let mut rep = self.call(r)?;
		let depth = rep[1];
		Ok((depth, rep.split_off(32)))
	}

	fn title(&mut self, win: u32, net_name: u32) -> String {
		for prop in [net_name, 39 /* WM_NAME */] {
			if let Ok(Some(v)) = self.property(win, prop) {
				return String::from_utf8_lossy(&v).into_owned();
			}
		}
		String::new()
	}

	/// The largest visible window whose title matches: (window, title, w, h).
	fn find(&mut self, matches: &dyn Fn(&str) -> bool) -> Result<Option<(u32, String, u16, u16)>, String> {
		let client_list = self.atom("_NET_CLIENT_LIST")?;
		let net_name = self.atom("_NET_WM_NAME")?;
		let mut candidates: Vec<u32> = match self.property(self.root, client_list)? {
			Some(v) => v.chunks_exact(4).map(|c| rd32(c, 0)).collect(),
			None => Vec::new(),
		};
		if candidates.is_empty() {
			// No window manager list: look two levels down the tree.
			for c in self.children(self.root)? {
				candidates.push(c);
				candidates.extend(self.children(c).unwrap_or_default());
			}
		}
		let mut best: Option<(u32, String, u16, u16)> = None;
		for w in candidates {
			let title = self.title(w, net_name);
			if !matches(&title) || !self.viewable(w) {
				continue;
			}
			let Ok((gw, gh)) = self.geometry(w) else { continue };
			if best.as_ref().is_none_or(|b| gw as u32 * gh as u32 > b.2 as u32 * b.3 as u32) {
				best = Some((w, title, gw, gh));
			}
		}
		Ok(best)
	}

	fn bpp(&self, depth: u8) -> Option<u8> {
		self.formats.iter().find(|f| f.0 == depth).map(|f| f.1)
	}
}

pub fn capture_studio(max_width: u32) -> Result<Shot, String> {
	capture(&is_studio, max_width)
}

fn capture(matches: &dyn Fn(&str) -> bool, max_width: u32) -> Result<Shot, String> {
	let mut x = X11::connect()?;
	let (win, title, w, h) = x
		.find(matches)?
		.ok_or("No visible Roblox Studio window found (it may be minimized or not open).")?;
	if w == 0 || h == 0 {
		return Err("Studio's window has no size".into());
	}
	// The window itself first; if the server won't give its contents
	// (some setups refuse GetImage on managed windows), the same area of
	// the screen.
	let (depth, data) = match x.image(win, 0, 0, w, h) {
		Ok(r) => r,
		Err(_) => {
			let (ox, oy) = x.origin(win)?;
			let root = x.root;
			x.image(root, ox.max(0), oy.max(0), w, h)?
		}
	};
	let bpp = x.bpp(depth).unwrap_or(0);
	if bpp != 32 || !(depth == 24 || depth == 32) {
		return Err(format!("unsupported X11 pixel format (depth {depth}, {bpp} bits per pixel)"));
	}
	let (w, h) = (w as usize, h as usize);
	if data.len() < w * h * 4 {
		return Err("X11 returned a short image".into());
	}
	let lsb = x.lsb_first;
	let rgb_at = |px: usize, py: usize| -> [u8; 3] {
		let o = (py * w + px) * 4;
		let p = &data[o..o + 4];
		if lsb { [p[2], p[1], p[0]] } else { [p[1], p[2], p[3]] }
	};
	let (ow, oh) = scaled(w, h, max_width as usize);
	let mut rgb = Vec::with_capacity(ow * oh * 3);
	for oy in 0..oh {
		for ox in 0..ow {
			rgb.extend(box_sample(&rgb_at, w, h, ow, oh, ox, oy));
		}
	}
	Ok(Shot {
		png: png(ow as u32, oh as u32, &rgb),
		width: ow as u32,
		height: oh as u32,
		title,
	})
}

fn scaled(w: usize, h: usize, max_w: usize) -> (usize, usize) {
	if w <= max_w {
		(w, h)
	} else {
		(max_w, (h * max_w / w).max(1))
	}
}

/// Averages the source pixels that land on output pixel (ox, oy).
fn box_sample(at: &impl Fn(usize, usize) -> [u8; 3], w: usize, h: usize, ow: usize, oh: usize, ox: usize, oy: usize) -> [u8; 3] {
	let (x0, x1) = (ox * w / ow, ((ox + 1) * w / ow).max(ox * w / ow + 1).min(w));
	let (y0, y1) = (oy * h / oh, ((oy + 1) * h / oh).max(oy * h / oh + 1).min(h));
	let mut sum = [0u32; 3];
	for y in y0..y1 {
		for x in x0..x1 {
			let p = at(x, y);
			for i in 0..3 {
				sum[i] += p[i] as u32;
			}
		}
	}
	let n = ((x1 - x0) * (y1 - y0)) as u32;
	sum.map(|s| (s / n) as u8)
}

fn crc32(chunks: &[&[u8]]) -> u32 {
	static TABLE: std::sync::LazyLock<[u32; 256]> = std::sync::LazyLock::new(|| {
		std::array::from_fn(|n| (0..8).fold(n as u32, |c, _| if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 }))
	});
	let mut c = 0xffff_ffffu32;
	for chunk in chunks {
		for &b in *chunk {
			c = TABLE[((c ^ b as u32) & 0xff) as usize] ^ (c >> 8);
		}
	}
	c ^ 0xffff_ffff
}

/// Encodes 8-bit RGB as PNG, each row Sub-filtered.
pub fn png(w: u32, h: u32, rgb: &[u8]) -> Vec<u8> {
	use flate2::write::ZlibEncoder;
	let stride = w as usize * 3;
	let mut raw = Vec::with_capacity((stride + 1) * h as usize);
	for row in rgb.chunks_exact(stride) {
		raw.push(1);
		for i in 0..stride {
			let left = if i >= 3 { row[i - 3] } else { 0 };
			raw.push(row[i].wrapping_sub(left));
		}
	}
	let mut z = ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
	z.write_all(&raw).expect("in-memory write");
	let idat = z.finish().expect("in-memory write");

	let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
	let mut chunk = |kind: &[u8; 4], data: &[u8]| {
		out.extend((data.len() as u32).to_be_bytes());
		out.extend(kind);
		out.extend(data);
		out.extend(crc32(&[kind, data]).to_be_bytes());
	};
	let mut ihdr = Vec::new();
	ihdr.extend(w.to_be_bytes());
	ihdr.extend(h.to_be_bytes());
	ihdr.extend([8, 2, 0, 0, 0]);
	chunk(b"IHDR", &ihdr);
	chunk(b"IDAT", &idat);
	chunk(b"IEND", &[]);
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn displays() {
		assert_eq!(display_number(":0"), Some(0));
		assert_eq!(display_number(":1.0"), Some(1));
		assert_eq!(display_number("unix:2"), Some(2));
		assert_eq!(display_number("remote:0"), None);
		assert_eq!(display_number("garbage"), None);
	}

	fn entry(family: u16, addr: &[u8], num: &[u8], name: &[u8], data: &[u8]) -> Vec<u8> {
		let mut v = family.to_be_bytes().to_vec();
		for f in [addr, num, name, data] {
			v.extend((f.len() as u16).to_be_bytes());
			v.extend(f);
		}
		v
	}

	#[test]
	fn cookies() {
		let mut file = entry(256, b"host", b"1", b"MIT-MAGIC-COOKIE-1", b"one");
		file.extend(entry(256, b"host", b"0", b"XDM-AUTHORIZATION-1", b"nope"));
		file.extend(entry(256, b"host", b"0", b"MIT-MAGIC-COOKIE-1", b"zero"));
		assert_eq!(find_cookie(&file, 0).unwrap(), b"zero");
		assert_eq!(find_cookie(&file, 1).unwrap(), b"one");
		assert_eq!(find_cookie(&file, 5), None);
		let wild = entry(65535, b"", b"", b"MIT-MAGIC-COOKIE-1", b"any");
		assert_eq!(find_cookie(&wild, 7).unwrap(), b"any");
		// Truncated files don't panic.
		assert_eq!(find_cookie(&file[..file.len() - 2], 0), None);
	}

	#[test]
	fn png_roundtrip() {
		use std::io::Read;
		let (w, h) = (3u32, 2u32);
		let rgb: Vec<u8> = (0..w * h * 3).map(|i| (i * 13) as u8).collect();
		let p = png(w, h, &rgb);
		assert_eq!(&p[..8], b"\x89PNG\r\n\x1a\n");
		// Walk the chunks, checking CRCs, and collect IDAT.
		let mut o = 8;
		let mut idat = Vec::new();
		let mut kinds = Vec::new();
		while o < p.len() {
			let len = u32::from_be_bytes(p[o..o + 4].try_into().unwrap()) as usize;
			let kind = &p[o + 4..o + 8];
			let data = &p[o + 8..o + 8 + len];
			let crc = u32::from_be_bytes(p[o + 8 + len..o + 12 + len].try_into().unwrap());
			assert_eq!(crc, crc32(&[kind, data]));
			kinds.push(String::from_utf8_lossy(kind).into_owned());
			if kind == b"IDAT" {
				idat.extend(data);
			}
			o += 12 + len;
		}
		assert_eq!(kinds, ["IHDR", "IDAT", "IEND"]);
		let mut raw = Vec::new();
		flate2::read::ZlibDecoder::new(&idat[..]).read_to_end(&mut raw).unwrap();
		// Undo the Sub filter.
		let stride = (w * 3) as usize;
		let mut back = Vec::new();
		for row in raw.chunks(stride + 1) {
			assert_eq!(row[0], 1);
			let mut out = vec![0u8; stride];
			for i in 0..stride {
				let left = if i >= 3 { out[i - 3] } else { 0 };
				out[i] = row[i + 1].wrapping_add(left);
			}
			back.extend(out);
		}
		assert_eq!(back, rgb);
		// The standard CRC-32 check value.
		assert_eq!(crc32(&[b"123456789"]), 0xcbf4_3926);
	}

	#[test]
	fn scaling() {
		assert_eq!(scaled(1920, 1080, 1280), (1280, 720));
		assert_eq!(scaled(800, 600, 1280), (800, 600));
		let at = |x: usize, _y: usize| [if x % 2 == 0 { 0 } else { 200 }; 3];
		// Two source pixels per output pixel average out.
		assert_eq!(box_sample(&at, 4, 1, 2, 1, 0, 0), [100; 3]);
	}

	#[test]
	fn studio_titles() {
		assert!(is_studio("Place1 - Roblox Studio"));
		assert!(is_studio("RobloxStudio2"));
		assert!(!is_studio("Firefox"));
	}

	/// Needs an X server; captures the window whose title contains
	/// $SALT_SHOT_TITLE (default: Studio's) into $SALT_SHOT_OUT:
	/// cargo test live_capture -- --ignored
	#[test]
	#[ignore]
	fn live_capture() {
		let want = std::env::var("SALT_SHOT_TITLE").ok();
		let matches = |t: &str| match &want {
			Some(w) => t.contains(w.as_str()),
			None => is_studio(t),
		};
		let s = capture(&matches, 1280).unwrap();
		let out = std::env::var("SALT_SHOT_OUT").unwrap_or_else(|_| "salt-shot.png".into());
		std::fs::write(&out, &s.png).unwrap();
		eprintln!("captured {}x{} of {:?}", s.width, s.height, s.title);
		assert!(s.width > 0);
	}
}
