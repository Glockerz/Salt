//! Turns meshes from Blender (or OBJ files) into what Salt's Studio
//! plugin builds an EditableMesh from.
//!
//! Everything that is plain arithmetic happens here rather than in
//! Luau: axis and unit conversion, object scale, centering, splitting
//! face attributes into the shared lists EditableMesh wants, and the
//! hashes that let the plugin move vertices instead of rebuilding.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// EditableMesh's own limits.
pub const MAX_VERTICES: usize = 60_000;
pub const MAX_TRIANGLES: usize = 20_000;
/// Largest texture side sent to Studio.
pub const MAX_TEXTURE: u64 = 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct Texture {
	pub hash: String,
	pub w: u64,
	pub h: u64,
	/// Base64 RGBA8, top row first.
	pub data: String,
}

/// A mesh as it arrives, before conversion.
#[derive(Debug, Clone, Default)]
pub struct Source {
	pub id: String,
	pub name: String,
	pub positions: Vec<[f64; 3]>,
	pub tris: Vec<[u32; 3]>,
	/// Per triangle: smooth shaded (shares normals with neighbours).
	pub smooth: Vec<bool>,
	/// Per triangle corner, origin bottom left (Blender and OBJ).
	pub uvs: Option<Vec<[f64; 2]>>,
	/// Per triangle corner, linear RGBA.
	pub colors: Option<Vec<[f64; 4]>>,
	/// Object to world, row-major, in the source's units and axes.
	pub matrix: [[f64; 4]; 4],
	/// The positions are already Y-up (OBJ); otherwise Z-up (Blender).
	pub y_up: bool,
	/// Material base color, linear RGBA.
	pub color: Option<[f64; 4]>,
	/// `None`: not sent (unchanged); `Some(None)`: removed.
	pub texture: Option<Option<Texture>>,
}

pub const IDENTITY: [[f64; 4]; 4] = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];

/// A converted mesh: the plugin command, minus texture data.
#[derive(Debug, Clone)]
pub struct Prepared {
	pub key: String,
	pub cmd: Value,
	/// Changes whenever anything the plugin builds would change.
	pub hash: String,
	pub texture: Option<Option<Texture>>,
}

fn floats(obj: &Value, key: &str) -> Result<Option<Vec<f64>>, String> {
	match obj.get(key) {
		None | Some(Value::Null) => Ok(None),
		Some(Value::Array(a)) => a
			.iter()
			.map(|v| v.as_f64().filter(|f| f.is_finite()).ok_or_else(|| format!("{key}: not a number")))
			.collect::<Result<Vec<_>, _>>()
			.map(Some),
		Some(_) => Err(format!("{key}: not an array")),
	}
}

fn chunks<const N: usize>(v: Vec<f64>, key: &str, expect: Option<usize>) -> Result<Vec<[f64; N]>, String> {
	if v.len() % N != 0 {
		return Err(format!("{key}: length {} is not a multiple of {N}", v.len()));
	}
	if let Some(n) = expect
		&& v.len() / N != n
	{
		return Err(format!("{key}: {} entries, expected one per triangle corner ({n})", v.len() / N));
	}
	Ok(v.chunks_exact(N).map(|c| std::array::from_fn(|i| c[i])).collect())
}

fn texture(v: &Value) -> Result<Option<Texture>, String> {
	if v.is_null() {
		return Ok(None);
	}
	let w = v["w"].as_u64().ok_or("texture.w missing")?;
	let h = v["h"].as_u64().ok_or("texture.h missing")?;
	let data = v["data"].as_str().ok_or("texture.data missing")?;
	if w == 0 || h == 0 || w > MAX_TEXTURE || h > MAX_TEXTURE {
		return Err(format!("texture must be 1 to {MAX_TEXTURE} pixels a side, not {w}x{h}"));
	}
	let bytes = w * h * 4;
	if data.len() as u64 != bytes.div_ceil(3) * 4 {
		return Err(format!("texture.data is not {w}x{h} RGBA8 in base64"));
	}
	let hash = match v["hash"].as_str() {
		Some(h) if !h.is_empty() => h.to_owned(),
		_ => format!("{:x}", Sha256::digest(data.as_bytes())),
	};
	Ok(Some(Texture { hash, w, h, data: data.to_owned() }))
}

/// Reads one object of the Blender add-on's payload.
pub fn from_blender(obj: &Value) -> Result<Source, String> {
	let id = obj["id"].as_str().filter(|s| !s.is_empty() && s.len() <= 200).ok_or("id missing")?;
	let name = obj["name"].as_str().unwrap_or(id);
	let positions = chunks::<3>(floats(obj, "positions")?.ok_or("positions missing")?, "positions", None)?;
	let raw_tris = floats(obj, "triangles")?.ok_or("triangles missing")?;
	if raw_tris.len() % 3 != 0 {
		return Err("triangles: length is not a multiple of 3".into());
	}
	let mut tris = Vec::with_capacity(raw_tris.len() / 3);
	for t in raw_tris.chunks_exact(3) {
		let mut tri = [0u32; 3];
		for (i, &f) in t.iter().enumerate() {
			if f < 0.0 || f.fract() != 0.0 || f >= positions.len() as f64 {
				return Err(format!("triangles: index {f} out of range"));
			}
			tri[i] = f as u32;
		}
		tris.push(tri);
	}
	let corners = tris.len() * 3;
	let smooth = match floats(obj, "smooth")? {
		Some(s) if s.len() == tris.len() => s.iter().map(|&f| f != 0.0).collect(),
		Some(s) => return Err(format!("smooth: {} entries for {} triangles", s.len(), tris.len())),
		None => vec![true; tris.len()],
	};
	let uvs = floats(obj, "uvs")?.map(|v| chunks::<2>(v, "uvs", Some(corners))).transpose()?;
	let colors = floats(obj, "colors")?.map(|v| chunks::<4>(v, "colors", Some(corners))).transpose()?;
	let matrix = match floats(obj, "matrix")? {
		Some(m) if m.len() == 16 => std::array::from_fn(|r| std::array::from_fn(|c| m[r * 4 + c])),
		Some(_) => return Err("matrix: expected 16 numbers".into()),
		None => IDENTITY,
	};
	let color = match floats(obj, "color")? {
		Some(c) if c.len() == 4 => Some([c[0], c[1], c[2], c[3]]),
		Some(c) if c.len() == 3 => Some([c[0], c[1], c[2], 1.0]),
		Some(_) => return Err("color: expected 3 or 4 numbers".into()),
		None => None,
	};
	let texture = match obj.get("texture") {
		None => None,
		Some(t) => Some(texture(t)?),
	};
	Ok(Source {
		id: id.to_owned(),
		name: name.to_owned(),
		positions,
		tris,
		smooth,
		uvs,
		colors,
		matrix,
		y_up: false,
		color,
		texture,
	})
}

/// Reads a Wavefront OBJ file: positions, UVs, faces (as fans), smooth
/// groups. Normals are worked out by Studio, materials are ignored.
pub fn parse_obj(text: &str, id: &str, name: &str) -> Result<Source, String> {
	let mut pos: Vec<[f64; 3]> = Vec::new();
	let mut vts: Vec<[f64; 2]> = Vec::new();
	let mut src = Source {
		id: id.to_owned(),
		name: name.to_owned(),
		matrix: IDENTITY,
		y_up: true,
		..Default::default()
	};
	let mut uvs: Vec<[f64; 2]> = Vec::new();
	let mut any_uv = false;
	let mut smooth = false;
	let num = |s: Option<&str>, n: usize| -> Result<f64, String> {
		s.and_then(|s| s.parse::<f64>().ok())
			.filter(|f| f.is_finite())
			.ok_or_else(|| format!("line {n}: bad number"))
	};
	for (n, line) in text.lines().enumerate() {
		let n = n + 1;
		let mut it = line.split_whitespace();
		match it.next() {
			Some("v") => pos.push([num(it.next(), n)?, num(it.next(), n)?, num(it.next(), n)?]),
			Some("vt") => vts.push([num(it.next(), n)?, num(it.next(), n).unwrap_or(0.0)]),
			Some("s") => smooth = !matches!(it.next(), Some("off" | "0") | None),
			Some("f") => {
				let mut face = Vec::new();
				for c in it {
					let mut idx = c.split('/');
					let resolve = |s: Option<&str>, len: usize| -> Result<Option<usize>, String> {
						let Some(s) = s.filter(|s| !s.is_empty()) else { return Ok(None) };
						let i: i64 = s.parse().map_err(|_| format!("line {n}: bad index {s}"))?;
						let i = if i < 0 { len as i64 + i } else { i - 1 };
						if i < 0 || i >= len as i64 {
							return Err(format!("line {n}: index {s} out of range"));
						}
						Ok(Some(i as usize))
					};
					let v = resolve(idx.next(), pos.len())?.ok_or_else(|| format!("line {n}: face without vertex"))?;
					let t = resolve(idx.next(), vts.len())?;
					face.push((v, t));
				}
				if face.len() < 3 {
					return Err(format!("line {n}: face with fewer than 3 vertices"));
				}
				for i in 1..face.len() - 1 {
					let corners = [face[0], face[i], face[i + 1]];
					src.tris.push(corners.map(|(v, _)| v as u32));
					src.smooth.push(smooth);
					for (_, t) in corners {
						any_uv |= t.is_some();
						uvs.push(t.map(|t| vts[t]).unwrap_or([0.0, 0.0]));
					}
				}
			}
			_ => {}
		}
	}
	if src.tris.is_empty() {
		return Err("no faces".into());
	}
	src.positions = pos;
	src.uvs = any_uv.then_some(uvs);
	Ok(src)
}

type M3 = [[f64; 3]; 3];

fn col(m: &M3, c: usize) -> [f64; 3] {
	[m[0][c], m[1][c], m[2][c]]
}
fn len(v: [f64; 3]) -> f64 {
	(v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}
fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
	a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn sub(a: [f64; 3], b: [f64; 3], k: f64) -> [f64; 3] {
	[a[0] - b[0] * k, a[1] - b[1] * k, a[2] - b[2] * k]
}
fn norm(v: [f64; 3]) -> [f64; 3] {
	let l = len(v);
	if l < 1e-12 { v } else { [v[0] / l, v[1] / l, v[2] / l] }
}
fn det(m: &M3) -> f64 {
	m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
		+ m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
}
fn mul(a: &M3, b: &M3) -> M3 {
	std::array::from_fn(|r| std::array::from_fn(|c| (0..3).map(|k| a[r][k] * b[k][c]).sum()))
}
fn apply(m: &M3, v: [f64; 3]) -> [f64; 3] {
	std::array::from_fn(|r| dot(m[r], v))
}

/// Blender (Z-up) to Roblox (Y-up): (x, y, z) -> (x, z, -y). A proper
/// rotation, so winding and handedness are kept.
const Z_TO_Y: M3 = [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]];
const Y_TO_Z: M3 = [[1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]];
const I3: M3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// Splits an object matrix into rotation (orthonormal, proper),
/// per-axis scale (the first axis negative for a mirrored object) and
/// translation. Shear is dropped.
fn decompose(m: &[[f64; 4]; 4]) -> (M3, [f64; 3], [f64; 3]) {
	let b: M3 = std::array::from_fn(|r| std::array::from_fn(|c| m[r][c]));
	let mut x = col(&b, 0);
	let y = col(&b, 1);
	let z = col(&b, 2);
	let mut scale = [len(x), len(y), len(z)];
	if det(&b) < 0.0 {
		scale[0] = -scale[0];
		x = [-x[0], -x[1], -x[2]];
	}
	// Gram-Schmidt; degenerate (zero-scale) axes fall back to identity.
	let ex = if len(x) > 1e-12 { norm(x) } else { [1.0, 0.0, 0.0] };
	let mut ey = norm(sub(y, ex, dot(y, ex)));
	if len(ey) < 0.5 {
		ey = norm(sub([0.0, 1.0, 0.0], ex, ex[1]));
	}
	let ez = [ex[1] * ey[2] - ex[2] * ey[1], ex[2] * ey[0] - ex[0] * ey[2], ex[0] * ey[1] - ex[1] * ey[0]];
	let rot = [[ex[0], ey[0], ez[0]], [ex[1], ey[1], ez[1]], [ex[2], ey[2], ez[2]]];
	(rot, scale, [m[0][3], m[1][3], m[2][3]])
}

fn round(v: f64, step: f64) -> f64 {
	let r = (v / step).round() * step;
	// Avoids "-0.0" and float noise like 0.30000000000000004 in JSON.
	if r == 0.0 { 0.0 } else { (r * 1e6).round() / 1e6 }
}

fn srgb(c: f64) -> f64 {
	let c = c.clamp(0.0, 1.0);
	if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

/// Deduplicates per-corner values into a flat list and per-corner ids.
fn shared<const N: usize>(corners: &[[f64; N]], step: f64) -> (Vec<f64>, Vec<u32>) {
	let mut ids: HashMap<[u64; N], u32> = HashMap::new();
	let mut flat = Vec::new();
	let mut idx = Vec::with_capacity(corners.len());
	for c in corners {
		let r: [f64; N] = c.map(|v| round(v, step));
		let key = r.map(f64::to_bits);
		let next = ids.len() as u32;
		let id = *ids.entry(key).or_insert_with(|| {
			flat.extend_from_slice(&r);
			next
		});
		idx.push(id);
	}
	(flat, idx)
}

/// Converts a mesh for the plugin. `scale` is studs per source unit.
pub fn prepare(src: Source, scale: f64) -> Result<Prepared, String> {
	if src.positions.len() > MAX_VERTICES {
		return Err(format!(
			"{} has {} vertices; Roblox allows {MAX_VERTICES} per mesh. Split it or use Decimate.",
			src.name,
			src.positions.len()
		));
	}
	if src.tris.len() > MAX_TRIANGLES {
		return Err(format!(
			"{} has {} triangles; Roblox allows {MAX_TRIANGLES} per mesh. Split it or use Decimate.",
			src.name,
			src.tris.len()
		));
	}
	if src.tris.is_empty() {
		return Err(format!("{} has no faces", src.name));
	}
	let (rot, s, t) = decompose(&src.matrix);
	let mirrored = s[0] < 0.0;
	let (to_r, from_r) = if src.y_up { (I3, I3) } else { (Z_TO_Y, Y_TO_Z) };
	let rot_r = mul(&mul(&to_r, &rot), &from_r);
	let pos_r = apply(&to_r, t).map(|v| v * scale);

	let verts: Vec<[f64; 3]> = src
		.positions
		.iter()
		.map(|p| apply(&to_r, [p[0] * s[0], p[1] * s[1], p[2] * s[2]]).map(|v| v * scale))
		.collect();
	let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
	for v in &verts {
		for i in 0..3 {
			lo[i] = lo[i].min(v[i]);
			hi[i] = hi[i].max(v[i]);
		}
	}
	let center: [f64; 3] = std::array::from_fn(|i| (lo[i] + hi[i]) / 2.0);
	let size: [f64; 3] = std::array::from_fn(|i| round(hi[i] - lo[i], 1e-4));
	let mut v_flat = Vec::with_capacity(verts.len() * 3);
	for v in &verts {
		for i in 0..3 {
			v_flat.push(round(v[i] - center[i], 1e-4));
		}
	}

	// A mirrored object turns its faces inside out unless the winding
	// flips with it; corner attributes follow the same order.
	let order: [usize; 3] = if mirrored { [0, 2, 1] } else { [0, 1, 2] };
	let mut t_flat = Vec::with_capacity(src.tris.len() * 3);
	let mut normal_keys: HashMap<(bool, u32), u32> = HashMap::new();
	let mut ni = Vec::with_capacity(src.tris.len() * 3);
	for (f, tri) in src.tris.iter().enumerate() {
		for &k in &order {
			t_flat.push(tri[k]);
			// Smooth faces share one normal per vertex; flat faces get one
			// of their own. Studio computes the values, so moving vertices
			// never needs new normals.
			let key = if src.smooth[f] { (true, tri[k]) } else { (false, f as u32) };
			let next = normal_keys.len() as u32;
			ni.push(*normal_keys.entry(key).or_insert(next));
		}
	}
	let reorder = |n: usize| -> Vec<usize> { (0..n / 3).flat_map(|f| order.map(|k| f * 3 + k)).collect() };
	let corner_order = reorder(src.tris.len() * 3);
	let uv = src.uvs.as_ref().map(|uvs| {
		let c: Vec<[f64; 2]> = corner_order.iter().map(|&i| [uvs[i][0], 1.0 - uvs[i][1]]).collect();
		shared(&c, 1e-5)
	});
	let colors = src.colors.as_ref().map(|cs| {
		let c: Vec<[f64; 4]> = corner_order
			.iter()
			.map(|&i| [srgb(cs[i][0]), srgb(cs[i][1]), srgb(cs[i][2]), cs[i][3].clamp(0.0, 1.0)])
			.collect();
		shared(&c, 1e-3)
	});

	let mut h = DefaultHasher::new();
	(verts.len(), &t_flat, &ni).hash(&mut h);
	if let Some((u, ui)) = &uv {
		(u.iter().map(|f| f.to_bits()).collect::<Vec<_>>(), ui).hash(&mut h);
	}
	if let Some((c, ci)) = &colors {
		(c.iter().map(|f| f.to_bits()).collect::<Vec<_>>(), ci).hash(&mut h);
	}
	let topo = format!("{:016x}", h.finish());

	// Part placement: the object's transform, moved to the mesh's center;
	// the pivot stays at the object's origin.
	let c_world = apply(&rot_r, center);
	let cf: Vec<f64> = (0..3)
		.map(|i| round(pos_r[i] + c_world[i], 1e-4))
		.chain(rot_r.iter().flatten().map(|&r| round(r, 1e-6)))
		.collect();
	let pivot: Vec<f64> = center.iter().map(|&c| round(-c, 1e-4)).collect();
	let color = src.color.map(|c| [srgb(c[0]), srgb(c[1]), srgb(c[2])].map(|v| round(v, 1e-4)));

	let mut cmd = json!({
		"type": "mesh",
		"key": src.id,
		"name": src.name,
		"v": v_flat,
		"t": t_flat,
		"nc": normal_keys.len(),
		"ni": ni,
		"cf": cf,
		"pivot": pivot,
		"size": size,
		"topo": topo,
	});
	if let Some((u, ui)) = uv {
		cmd["u"] = json!(u);
		cmd["ui"] = json!(ui);
	}
	if let Some((c, ci)) = colors {
		cmd["c"] = json!(c);
		cmd["ci"] = json!(ci);
	}
	if let Some(c) = color {
		cmd["color"] = json!(c);
	}
	let mut sha = Sha256::new();
	sha.update(topo.as_bytes());
	sha.update(cmd["v"].to_string().as_bytes());
	if let Some(c) = &cmd.get("color") {
		sha.update(c.to_string().as_bytes());
	}
	if let Some(Some(t)) = &src.texture {
		sha.update(t.hash.as_bytes());
	}
	let hash = format!("{:x}", sha.finalize());
	cmd["hash"] = json!(hash);
	Ok(Prepared {
		key: src.id,
		cmd,
		hash,
		texture: src.texture,
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	fn tri_obj() -> Value {
		json!({
			"id": "obj1", "name": "Tri",
			"positions": [0, 0, 0, 2, 0, 0, 0, 2, 0],
			"triangles": [0, 1, 2],
			"smooth": [0],
			"uvs": [0, 0, 1, 0, 0, 1],
		})
	}

	fn floats(v: &Value) -> Vec<f64> {
		v.as_array().unwrap().iter().map(|f| f.as_f64().unwrap()).collect()
	}

	#[test]
	fn converts_axes_and_centers() {
		let p = prepare(from_blender(&tri_obj()).unwrap(), 1.0).unwrap();
		// Blender (x, y, z) -> Roblox (x, z, -y), centered on its bounds:
		// x in 0..2, z in -2..0, so the center is (1, 0, -1).
		assert_eq!(floats(&p.cmd["v"]), [-1.0, 0.0, 1.0, 1.0, 0.0, 1.0, -1.0, 0.0, -1.0]);
		assert_eq!(floats(&p.cmd["size"]), [2.0, 0.0, 2.0]);
		assert_eq!(floats(&p.cmd["cf"])[..3], [1.0, 0.0, -1.0]);
		assert_eq!(floats(&p.cmd["pivot"]), [-1.0, 0.0, 1.0]);
		// UVs flip to Roblox's top-left origin.
		assert_eq!(floats(&p.cmd["u"]), [0.0, 1.0, 1.0, 1.0, 0.0, 0.0]);
		assert_eq!(p.cmd["nc"], 1, "a flat triangle has one normal");
	}

	#[test]
	fn scale_and_transform() {
		let mut o = tri_obj();
		// Moved to (10, 20, 30), scaled 3x on X, rotated 90° about Z.
		o["matrix"] = json!([0, -1, 0, 10, 3, 0, 0, 20, 0, 0, 1, 30, 0, 0, 0, 1]);
		let p = prepare(from_blender(&o).unwrap(), 2.0).unwrap();
		// Object scale goes into the vertices (x 0..6), studs scale too.
		assert_eq!(floats(&p.cmd["size"]), [12.0, 0.0, 4.0]);
		let cf = floats(&p.cmd["cf"]);
		// Rotation stays orthonormal.
		let r = &cf[3..];
		for row in r.chunks(3) {
			assert!((row.iter().map(|x| x * x).sum::<f64>() - 1.0).abs() < 1e-9);
		}
		// Origin (10, 20, 30) Blender -> (10, 30, -20) Roblox, times 2;
		// the pivot offset leads back to it.
		let rot: Vec<Vec<f64>> = r.chunks(3).map(|c| c.to_vec()).collect();
		let piv = floats(&p.cmd["pivot"]);
		let origin: Vec<f64> = (0..3).map(|i| cf[i] + (0..3).map(|k| rot[i][k] * piv[k]).sum::<f64>()).collect();
		for (a, b) in origin.iter().zip([20.0, 60.0, -40.0]) {
			assert!((a - b).abs() < 1e-3, "{origin:?}");
		}
	}

	#[test]
	fn mirrored_flips_winding() {
		let mut o = tri_obj();
		o["matrix"] = json!([-1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]);
		let p = prepare(from_blender(&o).unwrap(), 1.0).unwrap();
		assert_eq!(floats(&p.cmd["t"]), [0.0, 2.0, 1.0]);
		// UVs follow the corners.
		assert_eq!(floats(&p.cmd["u"]), [0.0, 1.0, 0.0, 0.0, 1.0, 1.0]);
	}

	#[test]
	fn topology_hash_ignores_positions() {
		let a = prepare(from_blender(&tri_obj()).unwrap(), 1.0).unwrap();
		let mut moved = tri_obj();
		moved["positions"] = json!([0, 0, 1, 3, 0, 0, 0, 2, 0]);
		let b = prepare(from_blender(&moved).unwrap(), 1.0).unwrap();
		assert_eq!(a.cmd["topo"], b.cmd["topo"], "moving vertices keeps the topology");
		assert_ne!(a.hash, b.hash, "but changes the content");
		let mut cut = tri_obj();
		cut["positions"] = json!([0, 0, 0, 2, 0, 0, 0, 2, 0, 2, 2, 0]);
		cut["triangles"] = json!([0, 1, 2, 1, 3, 2]);
		cut["smooth"] = json!([0, 0]);
		cut["uvs"] = json!([0, 0, 1, 0, 0, 1, 1, 0, 1, 1, 0, 1]);
		let c = prepare(from_blender(&cut).unwrap(), 1.0).unwrap();
		assert_ne!(a.cmd["topo"], c.cmd["topo"]);
	}

	#[test]
	fn smooth_normals_shared() {
		let mut o = tri_obj();
		o["positions"] = json!([0, 0, 0, 2, 0, 0, 0, 2, 0, 2, 2, 0]);
		o["triangles"] = json!([0, 1, 2, 1, 3, 2]);
		o["smooth"] = json!([1, 1]);
		o["uvs"] = Value::Null;
		let p = prepare(from_blender(&o).unwrap(), 1.0).unwrap();
		assert_eq!(p.cmd["nc"], 4, "one per vertex");
		assert!(p.cmd.get("u").is_none());
		o["smooth"] = json!([0, 0]);
		let p = prepare(from_blender(&o).unwrap(), 1.0).unwrap();
		assert_eq!(p.cmd["nc"], 2, "one per face");
		assert_eq!(floats(&p.cmd["ni"]), [0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
	}

	#[test]
	fn colors_to_srgb_and_shared() {
		let mut o = tri_obj();
		o["colors"] = json!([1, 0, 0, 1, 1, 0, 0, 1, 0.5, 0.5, 0.5, 1]);
		o["color"] = json!([0.214, 0.214, 0.214, 1]);
		let p = prepare(from_blender(&o).unwrap(), 1.0).unwrap();
		assert_eq!(floats(&p.cmd["ci"]), [0.0, 0.0, 1.0]);
		let c = floats(&p.cmd["c"]);
		assert_eq!(c[..4], [1.0, 0.0, 0.0, 1.0]);
		assert!((c[4] - 0.735).abs() < 0.001, "linear 0.5 is sRGB 0.735: {c:?}");
		assert!((floats(&p.cmd["color"])[0] - 0.5).abs() < 0.01);
	}

	#[test]
	fn rejects_bad_input() {
		let bad = |f: &dyn Fn(&mut Value)| {
			let mut o = tri_obj();
			f(&mut o);
			from_blender(&o).and_then(|s| prepare(s, 1.0)).unwrap_err()
		};
		assert!(bad(&|o| o["triangles"] = json!([0, 1, 3])).contains("out of range"));
		assert!(bad(&|o| o["triangles"] = json!([0, 1, 1.5])).contains("out of range"));
		assert!(bad(&|o| o["triangles"] = json!([0, 1])).contains("multiple of 3"));
		assert!(bad(&|o| o["positions"] = json!([0, 0])).contains("multiple of 3"));
		assert!(bad(&|o| o["positions"] = json!("x")).contains("not an array"));
		assert!(bad(&|o| o["uvs"] = json!([0, 0])).contains("per triangle corner"));
		assert!(bad(&|o| o["smooth"] = json!([1, 1])).contains("smooth"));
		assert!(bad(&|o| o["id"] = json!("")).contains("id"));
		assert!(bad(&|o| o["matrix"] = json!([1, 2])).contains("matrix"));
		assert!(bad(&|o| o["texture"] = json!({"w": 2, "h": 2, "data": "AAAA"})).contains("base64"));
		assert!(bad(&|o| o["texture"] = json!({"w": 4096, "h": 2, "data": ""})).contains("pixels"));
		assert!(bad(&|o| {
			o["triangles"] = json!([]);
			o["smooth"] = json!([]);
			o["uvs"] = Value::Null;
		})
		.contains("no faces"));
		// Non-finite numbers can't come through JSON, but huge meshes can.
		let n = MAX_TRIANGLES + 1;
		let mut o = tri_obj();
		o["triangles"] = json!(vec![0; n * 3].iter().enumerate().map(|(i, _)| i % 3).collect::<Vec<_>>());
		o["smooth"] = Value::Null;
		o["uvs"] = Value::Null;
		assert!(prepare(from_blender(&o).unwrap(), 1.0).unwrap_err().contains("20000 per mesh"));
	}

	#[test]
	fn texture_field() {
		let mut o = tri_obj();
		// 2x2 RGBA8 = 16 bytes = 24 base64 chars.
		o["texture"] = json!({"w": 2, "h": 2, "data": "A".repeat(24), "hash": "abc"});
		let s = from_blender(&o).unwrap();
		assert_eq!(s.texture.as_ref().unwrap().as_ref().unwrap().hash, "abc");
		o["texture"] = Value::Null;
		assert_eq!(from_blender(&o).unwrap().texture, Some(None), "null removes it");
		o.as_object_mut().unwrap().remove("texture");
		assert_eq!(from_blender(&o).unwrap().texture, None, "absent keeps it");
	}

	#[test]
	fn obj_files() {
		let text = "# cube side\nv 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\ns 1\nf 1/1 2/2 3/3 4/4\nf -4 -2 -1\n";
		let s = parse_obj(text, "k", "Quad").unwrap();
		assert_eq!(s.tris, [[0, 1, 2], [0, 2, 3], [0, 2, 3]]);
		assert_eq!(s.smooth, [true, true, true]);
		assert_eq!(s.uvs.as_ref().unwrap().len(), 9);
		let p = prepare(s, 1.0).unwrap();
		// OBJ is already Y-up: no axis change, only centering.
		assert_eq!(floats(&p.cmd["size"]), [1.0, 1.0, 0.0]);
		assert!(parse_obj("v 0 0 0\nf 1 2 3\n", "k", "n").unwrap_err().contains("out of range"));
		assert!(parse_obj("v 0 0\n", "k", "n").unwrap_err().contains("bad number"));
		assert!(parse_obj("v 0 0 0\n", "k", "n").unwrap_err().contains("no faces"));
		assert!(parse_obj("v 0 0 0\nv 1 0 0\nf 1 2\n", "k", "n").unwrap_err().contains("fewer than 3"));
	}
}
