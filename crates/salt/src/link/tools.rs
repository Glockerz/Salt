//! Salt's own Studio tools, offered through `salt mcp` next to Studio's
//! built-in ones, and through `salt studio` on the command line. They
//! all run in the Salt instance hosting Studio (see `host_call`).

use std::time::Duration;

use serde_json::{Value, json};

use super::{Link, Reply, mesh, output, screenshot};

/// Every tool name starts with this, so the MCP bridge knows which
/// calls are Salt's and which go to Studio's own MCP server.
pub const PREFIX: &str = "salt_";

pub fn definitions() -> Value {
	let target = json!({
		"type": "string", "enum": ["edit", "server", "client"],
		"description": "Which DataModel: edit (default, the place being edited) or, during a playtest, its server or client (Play mode only).",
	});
	json!([
		{
			"name": "salt_status",
			"description": "Shows whether Salt's Studio plugin and the Blender add-on are connected, which place is open, and the Blender sync settings. Call this first when another salt_ tool says something isn't connected.",
			"inputSchema": {"type": "object", "properties": {}},
		},
		{
			"name": "salt_run",
			"description": "Runs Luau in Roblox Studio through Salt's plugin, with plugin permissions, and returns what the code returns plus anything it printed. Changes are recorded as one undo step. Values are converted to JSON: Instances become their full names, Vector3/CFrame/Color3 become arrays. Errors come back with their line numbers.",
			"inputSchema": {"type": "object", "required": ["code"], "properties": {
				"code": {"type": "string", "description": "Luau source. Use `return` to send back a value."},
				"target": target,
				"timeout": {"type": "number", "description": "Seconds to wait (default 30, at most 300)."},
			}},
		},
		{
			"name": "salt_query",
			"description": "Finds instances in the open place without writing Luau: filter by class (IsA), name (substring, or a Lua pattern when it starts with ^), CollectionService tag, and read chosen properties. Returns paths usable in salt_apply.",
			"inputSchema": {"type": "object", "properties": {
				"root": {"type": "string", "description": "Where to search, e.g. Workspace or Workspace.Map (default: the whole game)."},
				"class": {"type": "string", "description": "Class name, matched with IsA (BasePart matches Parts and MeshParts)."},
				"name": {"type": "string"},
				"tag": {"type": "string"},
				"properties": {"type": "array", "items": {"type": "string"}, "description": "Property names to read for each match."},
				"depth": {"type": "integer", "description": "How deep below root to search (default: unlimited)."},
				"limit": {"type": "integer", "description": "Most matches to return (default 200)."},
				"target": target,
			}},
		},
		{
			"name": "salt_apply",
			"description": "Applies a batch of edits as one undo step and returns what changed. Ops: {op:'set', path, props:{Name:value}}, {op:'create', class, parent, name?, props?}, {op:'delete', path}, {op:'move', path, parent}, {op:'tag'|'untag', path, tag}, {op:'attr', path, name, value}. Values: numbers, strings, booleans; [x,y,z] for Vector3; [x,y,z] or 12 numbers for CFrame; [r,g,b] (0-1) or '#rrggbb' for Color3; [xs,xo,ys,yo] for UDim2; enum item names as strings; instance paths for references. Paths are dotted from game, e.g. Workspace.Model.Part.",
			"inputSchema": {"type": "object", "required": ["ops"], "properties": {
				"ops": {"type": "array", "items": {"type": "object"}},
				"name": {"type": "string", "description": "Undo step name."},
			}},
		},
		{
			"name": "salt_output",
			"description": "Reads Studio's Output (engine messages, prints and warnings from scripts and plugins, errors) from Studio's log files. Works while Studio is busy or a playtest runs. Pass next_since from the previous call as since to get only new lines.",
			"inputSchema": {"type": "object", "properties": {
				"since": {"type": "integer"},
				"limit": {"type": "integer", "description": "Most lines (default 100)."},
				"level": {"type": "string", "enum": ["all", "warnings", "errors"]},
				"contains": {"type": "string", "description": "Only lines containing this text (any case)."},
			}},
		},
		{
			"name": "salt_screenshot",
			"description": "Captures the Roblox Studio window as a PNG, to check how a change looks.",
			"inputSchema": {"type": "object", "properties": {
				"max_width": {"type": "integer", "description": "Scale down to at most this width (default 1280)."},
			}},
		},
		{
			"name": "salt_playtest",
			"description": "Starts or stops a playtest. start runs Play (a character, with a server and a client) or Run (no character, no client); stop ends the running test, discarding changes made during it. Only one runs at a time. Inspect it with salt_run (target server or client) and salt_output.",
			"inputSchema": {"type": "object", "required": ["action"], "properties": {
				"action": {"type": "string", "enum": ["start", "stop"]},
				"mode": {"type": "string", "enum": ["play", "run"], "description": "For start (default play)."},
			}},
		},
		{
			"name": "salt_import_file",
			"description": "Imports a mesh file (Wavefront .obj) into Studio as a MeshPart. By default it becomes an EditableMesh preview, which is not saved with the place; commit uploads it with the Studio user's account so it is saved (ask the user first: it creates an asset). Importing the same file again updates that MeshPart in place, keeping its other properties but taking position and size from the file. The file must be where Salt can read it (Documents or Pictures under Flatpak).",
			"inputSchema": {"type": "object", "required": ["path"], "properties": {
				"path": {"type": "string"},
				"name": {"type": "string"},
				"scale": {"type": "number", "description": "Studs per file unit (default: the Blender scale setting)."},
				"commit": {"type": "boolean"},
			}},
		},
		{
			"name": "salt_import_from_blender",
			"description": "Sends meshes from the open Blender scene to Studio through the Salt Link add-on: the selected objects, or the ones named. commit uploads them as saved assets with the Studio user's account instead of EditableMesh previews (ask the user first: it creates assets). Follows the Blender settings in Salt (it fails if Blender updates are off).",
			"inputSchema": {"type": "object", "properties": {
				"objects": {"type": "array", "items": {"type": "string"}, "description": "Blender object names (default: the selection)."},
				"commit": {"type": "boolean"},
			}},
		},
	])
}

fn secs(args: &Value, key: &str, default: u64, max: u64) -> Duration {
	Duration::from_secs_f64(args[key].as_f64().unwrap_or(default as f64).clamp(1.0, max as f64))
}

fn target(args: &Value) -> Result<&str, String> {
	match args["target"].as_str() {
		None => Ok("edit"),
		Some(t @ ("edit" | "server" | "client")) => Ok(t),
		Some(t) => Err(format!("target must be edit, server or client, not {t}")),
	}
}

/// Copies the listed fields of `args` into a plugin command.
fn command(kind: &str, args: &Value, fields: &[&str]) -> Value {
	let mut c = json!({"type": kind});
	for f in fields {
		if let Some(v) = args.get(*f)
			&& !v.is_null()
		{
			c[*f] = v.clone();
		}
	}
	c
}

/// Runs a tool in the Salt instance hosting Studio.
pub fn host_call(link: &Link, tool: &str, args: &Value) -> Reply {
	let args = if args.is_object() { args } else { &json!({}) };
	match tool {
		"salt_status" => Ok(link.status()),
		"salt_run" => {
			let code = args["code"].as_str().ok_or("code is required")?;
			let timeout = secs(args, "timeout", 30, 300);
			let cmd = json!({"type": "run", "code": code, "timeout": timeout.as_secs_f64()});
			link.call_plugin(target(args)?, cmd, timeout + Duration::from_secs(5))
		}
		"salt_query" => {
			let cmd = command("query", args, &["root", "class", "name", "tag", "properties", "depth", "limit"]);
			link.call_plugin(target(args)?, cmd, Duration::from_secs(30))
		}
		"salt_apply" => {
			if !args["ops"].is_array() {
				return Err("ops must be an array".into());
			}
			link.call_plugin("edit", command("apply", args, &["ops", "name"]), Duration::from_secs(60))
		}
		"salt_output" => {
			let level = args["level"].as_str().unwrap_or("all");
			if !matches!(level, "all" | "warnings" | "errors") {
				return Err("level must be all, warnings or errors".into());
			}
			Ok(output::query(&output::Query {
				since: args["since"].as_u64().unwrap_or(0),
				limit: args["limit"].as_u64().unwrap_or(100).min(2000) as usize,
				level,
				contains: args["contains"].as_str(),
			}))
		}
		"salt_screenshot" => {
			let max = args["max_width"].as_u64().unwrap_or(1280).clamp(64, 3840) as u32;
			let shot = screenshot::capture_studio(max)?;
			Ok(json!({
				"image": super::client::base64(&shot.png),
				"width": shot.width,
				"height": shot.height,
				"window": shot.title,
			}))
		}
		"salt_playtest" => match args["action"].as_str() {
			Some("start") => {
				let mode = match args["mode"].as_str() {
					None | Some("play") => "play",
					Some("run") => "run",
					Some(m) => return Err(format!("mode must be play or run, not {m}")),
				};
				link.call_plugin("edit", json!({"type": "playtest", "mode": mode}), Duration::from_secs(30))
			}
			Some("stop") => link.call_plugin("server", json!({"type": "end_test"}), Duration::from_secs(15)),
			_ => Err("action must be start or stop".into()),
		},
		"salt_import_file" => {
			let path = args["path"].as_str().ok_or("path is required")?;
			let p = std::path::Path::new(path);
			let ext = p.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
			if ext.as_deref() != Some("obj") {
				return Err("only Wavefront .obj files can be imported directly; send other formats from Blender".into());
			}
			let meta = std::fs::metadata(p).map_err(|e| format!("{path}: {e}"))?;
			if meta.len() > 256 << 20 {
				return Err(format!("{path} is too large"));
			}
			let text = std::fs::read_to_string(p).map_err(|e| format!("{path}: {e}"))?;
			let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("Mesh");
			let name = args["name"].as_str().unwrap_or(stem);
			let src = mesh::parse_obj(&text, &format!("file:{}", p.display()), name)?;
			let scale = args["scale"].as_f64().unwrap_or_else(|| link.settings().blender_scale);
			if !(0.001..=1000.0).contains(&scale) {
				return Err("scale must be between 0.001 and 1000".into());
			}
			let commit = args["commit"].as_bool().unwrap_or(false);
			link.import_mesh(src, scale, commit, Duration::from_secs(if commit { 180 } else { 60 }))
		}
		"salt_import_from_blender" => {
			let objects = match &args["objects"] {
				Value::Null => None,
				Value::Array(a) => Some(a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()),
				_ => return Err("objects must be a list of names".into()),
			};
			let commit = args["commit"].as_bool().unwrap_or(false);
			link.import_from_blender(objects, commit, Duration::from_secs(if commit { 300 } else { 60 }))
		}
		_ => Err(format!("unknown tool {tool}")),
	}
}

/// Turns a host result into MCP tool-call content.
pub fn mcp_content(tool: &str, result: Reply) -> Value {
	match result {
		Ok(v) if tool == "salt_screenshot" && v["image"].is_string() => json!({
			"content": [
				{"type": "image", "data": v["image"], "mimeType": "image/png"},
				{"type": "text", "text": format!("{} ({}x{})", v["window"].as_str().unwrap_or("Studio"), v["width"], v["height"])},
			],
		}),
		Ok(v) => {
			let text = match &v {
				Value::String(s) => s.clone(),
				_ => serde_json::to_string_pretty(&v).unwrap_or_default(),
			};
			json!({"content": [{"type": "text", "text": text}]})
		}
		Err(e) => json!({"content": [{"type": "text", "text": e}], "isError": true}),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn definitions_are_well_formed() {
		let defs = definitions();
		let defs = defs.as_array().unwrap();
		assert!(defs.len() >= 9);
		let mut names = std::collections::HashSet::new();
		for d in defs {
			let name = d["name"].as_str().unwrap();
			assert!(name.starts_with(PREFIX), "{name}");
			assert!(names.insert(name), "duplicate {name}");
			assert!(d["description"].as_str().unwrap().len() > 20);
			assert_eq!(d["inputSchema"]["type"], "object");
			for r in d["inputSchema"]["required"].as_array().into_iter().flatten() {
				assert!(d["inputSchema"]["properties"].get(r.as_str().unwrap()).is_some(), "{name}: {r}");
			}
		}
	}

	#[test]
	fn content() {
		let ok = mcp_content("salt_run", Ok(json!({"a": 1})));
		assert!(ok["content"][0]["text"].as_str().unwrap().contains("\"a\": 1"));
		assert!(ok.get("isError").is_none());
		let e = mcp_content("salt_run", Err("nope".into()));
		assert_eq!(e["isError"], true);
		let img = mcp_content("salt_screenshot", Ok(json!({"image": "AAAA", "width": 2, "height": 1, "window": "W"})));
		assert_eq!(img["content"][0]["type"], "image");
		assert_eq!(img["content"][1]["text"], "W (2x1)");
	}

	#[test]
	fn command_fields() {
		let c = command("query", &json!({"class": "Part", "limit": 5, "name": null, "junk": 1}), &["class", "name", "limit"]);
		assert_eq!(c, json!({"type": "query", "class": "Part", "limit": 5}));
	}
}
