//! `salt studio`: Salt's Studio tools from the command line, for
//! scripts and for AI tools that prefer a shell to MCP.

use std::io::Read;
use std::process::ExitCode;

use serde_json::{Value, json};

use super::client::Client;

/// docs/studio-link.md, so the guide matches the installed Salt.
const GUIDE: &str = include_str!("../../../../docs/studio-link.md");

const USAGE: &str = "\
Usage: salt studio <command> [options]

Talks to Roblox Studio through Salt's Studio Link (Studio must be running
through Salt, with a place open). Results are JSON on stdout. For how to
use the tools (paths, edit ops, values, playtests, meshes), run:
salt studio guide

Commands:
  status                         Plugin, Blender and settings status
  run [FILE | -e CODE]           Run Luau in Studio (stdin without FILE)
      [--target edit|server|client] [--timeout SECONDS]
  query [--class C] [--name N] [--tag T] [--root PATH]
        [--props A,B] [--depth N] [--limit N]
  apply [FILE]                   Apply a JSON list of edit ops (stdin without FILE)
  output [--since N] [--level all|warnings|errors] [--contains TEXT]
         [--limit N] [--follow]
  screenshot [FILE.png]          Capture Studio's window (default studio.png)
  playtest start [--mode play|run] | playtest stop
  import FILE.obj [--commit] [--scale S] [--name NAME]
  blender [--commit] [OBJECT ...]  Send the Blender selection (or the objects named)
  call TOOL [JSON]               Call any tool by name
  tools                          List the tools as JSON
  guide                          Print the guide for AI agents and scripts
  blender-addon [FILE]           Write the Blender add-on (default salt_link.py)
  pair                           Show the port and pairing key for the Blender add-on
  serve [--port N]               Run only the link, without Salt's UI (for testing)
";

struct Args {
	positional: Vec<String>,
	flags: Vec<(String, Option<String>)>,
}

const SWITCHES: &[&str] = &["commit", "follow"];

fn parse(args: &[String]) -> Result<Args, String> {
	let mut a = Args {
		positional: Vec::new(),
		flags: Vec::new(),
	};
	let mut it = args.iter();
	while let Some(s) = it.next() {
		if let Some(name) = s.strip_prefix("--") {
			if let Some((k, v)) = name.split_once('=') {
				a.flags.push((k.to_owned(), Some(v.to_owned())));
			} else if SWITCHES.contains(&name) {
				a.flags.push((name.to_owned(), None));
			} else {
				let v = it.next().ok_or_else(|| format!("--{name} needs a value"))?;
				a.flags.push((name.to_owned(), Some(v.clone())));
			}
		} else if s == "-e" {
			let v = it.next().ok_or("-e needs code")?;
			a.flags.push(("e".into(), Some(v.clone())));
		} else {
			a.positional.push(s.clone());
		}
	}
	Ok(a)
}

impl Args {
	fn get(&self, k: &str) -> Option<&str> {
		self.flags.iter().rev().find(|(n, _)| n == k).and_then(|(_, v)| v.as_deref())
	}
	fn has(&self, k: &str) -> bool {
		self.flags.iter().any(|(n, _)| n == k)
	}
	fn num(&self, k: &str) -> Result<Option<f64>, String> {
		self.get(k).map(|v| v.parse::<f64>().map_err(|_| format!("--{k}: not a number: {v}"))).transpose()
	}
}

fn read_input(file: Option<&String>) -> Result<String, String> {
	match file.map(String::as_str) {
		None | Some("-") => {
			let mut s = String::new();
			std::io::stdin().read_to_string(&mut s).map_err(|e| e.to_string())?;
			Ok(s)
		}
		Some(f) => std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}")),
	}
}

fn absolute(p: &str) -> String {
	let path = std::path::Path::new(p);
	if path.is_absolute() {
		return p.to_owned();
	}
	std::env::current_dir().map(|d| d.join(path).display().to_string()).unwrap_or_else(|_| p.to_owned())
}

fn print(v: &Value) {
	match v {
		Value::String(s) => println!("{s}"),
		_ => println!("{}", serde_json::to_string_pretty(v).unwrap_or_default()),
	}
}

/// The tool and arguments for a command, or None for local commands.
fn tool_call(cmd: &str, a: &Args) -> Result<(String, Value), String> {
	let p = &a.positional;
	let mut args = json!({});
	let tool = match cmd {
		"status" => "salt_status",
		"run" => {
			args["code"] = json!(match a.get("e") {
				Some(code) => code.to_owned(),
				None => read_input(p.first())?,
			});
			if let Some(t) = a.get("target") {
				args["target"] = json!(t);
			}
			if let Some(t) = a.num("timeout")? {
				args["timeout"] = json!(t);
			}
			"salt_run"
		}
		"query" => {
			for k in ["class", "name", "tag", "root"] {
				if let Some(v) = a.get(k) {
					args[k] = json!(v);
				}
			}
			if let Some(props) = a.get("props") {
				args["properties"] = json!(props.split(',').map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>());
			}
			for k in ["depth", "limit"] {
				if let Some(n) = a.num(k)? {
					args[k] = json!(n as u64);
				}
			}
			"salt_query"
		}
		"apply" => {
			let ops: Value = serde_json::from_str(&read_input(p.first())?).map_err(|e| format!("ops: {e}"))?;
			args = match ops {
				Value::Array(_) => json!({"ops": ops}),
				Value::Object(_) => ops,
				_ => return Err("expected a JSON list of ops".into()),
			};
			"salt_apply"
		}
		"output" => {
			if let Some(n) = a.num("since")? {
				args["since"] = json!(n as u64);
			}
			if let Some(n) = a.num("limit")? {
				args["limit"] = json!(n as u64);
			}
			for k in ["level", "contains"] {
				if let Some(v) = a.get(k) {
					args[k] = json!(v);
				}
			}
			"salt_output"
		}
		"screenshot" => "salt_screenshot",
		"playtest" => {
			args["action"] = json!(p.first().ok_or("playtest start or playtest stop")?);
			if let Some(m) = a.get("mode") {
				args["mode"] = json!(m);
			}
			"salt_playtest"
		}
		"import" => {
			args["path"] = json!(absolute(p.first().ok_or("import needs a file")?));
			args["commit"] = json!(a.has("commit"));
			if let Some(s) = a.num("scale")? {
				args["scale"] = json!(s);
			}
			if let Some(n) = a.get("name") {
				args["name"] = json!(n);
			}
			"salt_import_file"
		}
		"blender" => {
			if !p.is_empty() {
				args["objects"] = json!(p);
			}
			args["commit"] = json!(a.has("commit"));
			"salt_import_from_blender"
		}
		"call" => {
			let tool = p.first().ok_or("call needs a tool name")?;
			if let Some(j) = p.get(1) {
				args = serde_json::from_str(j).map_err(|e| format!("arguments: {e}"))?;
			}
			return Ok((tool.clone(), args));
		}
		_ => return Err(format!("unknown command {cmd}\n\n{USAGE}")),
	};
	Ok((tool.to_owned(), args))
}

fn run_inner(argv: &[String]) -> Result<(), String> {
	let Some(cmd) = argv.first() else {
		print!("{USAGE}");
		return Ok(());
	};
	let a = parse(&argv[1..])?;
	match cmd.as_str() {
		"help" | "--help" | "-h" => {
			print!("{USAGE}");
			return Ok(());
		}
		"tools" => {
			print(&super::tools::definitions());
			return Ok(());
		}
		"guide" => {
			print!("{GUIDE}");
			return Ok(());
		}
		"blender-addon" => {
			let out = a.positional.first().map(String::as_str).unwrap_or("salt_link.py");
			std::fs::write(out, super::plugin::addon()).map_err(|e| format!("{out}: {e}"))?;
			eprintln!("Wrote {out}. In Blender: Edit → Preferences → Add-ons → Install from Disk.");
			return Ok(());
		}
		"pair" => {
			let cfg = crate::config::Config::load().map_err(|e| e.to_string())?;
			let token = super::token().map_err(|e| e.to_string())?;
			println!("port {}\nkey  {token}\nfile {}", cfg.link.port, super::token_path().display());
			return Ok(());
		}
		"serve" => {
			let mut cfg = crate::config::Config::load().map_err(|e| e.to_string())?.link;
			if let Some(p) = a.num("port")? {
				cfg.port = p as u16;
			}
			cfg.enabled = true;
			return super::serve_standalone(cfg).map_err(|e| e.to_string());
		}
		_ => {}
	}
	let (tool, args) = tool_call(cmd, &a)?;
	let client = Client::from_config()?;
	if cmd == "output" && a.has("follow") {
		let mut args = args;
		loop {
			let v = client.call(&tool, &args)?;
			for e in v["entries"].as_array().into_iter().flatten() {
				println!("{} [{}] {}", e["time"].as_str().unwrap_or(""), e["level"].as_str().unwrap_or(""), e["text"].as_str().unwrap_or(""));
			}
			args["since"] = v["next_since"].clone();
			std::thread::sleep(std::time::Duration::from_millis(500));
		}
	}
	let v = client.call(&tool, &args)?;
	if tool == "salt_screenshot" {
		let out = a.positional.first().map(String::as_str).unwrap_or("studio.png");
		let png = decode_base64(v["image"].as_str().unwrap_or("")).ok_or("bad image data")?;
		std::fs::write(out, png).map_err(|e| format!("{out}: {e}"))?;
		println!("Wrote {out} ({}x{}) of {}", v["width"], v["height"], v["window"].as_str().unwrap_or("Studio"));
		return Ok(());
	}
	print(&v);
	Ok(())
}

fn decode_base64(s: &str) -> Option<Vec<u8>> {
	let val = |c: u8| -> Option<u32> {
		Some(match c {
			b'A'..=b'Z' => c - b'A',
			b'a'..=b'z' => c - b'a' + 26,
			b'0'..=b'9' => c - b'0' + 52,
			b'+' => 62,
			b'/' => 63,
			_ => return None,
		} as u32)
	};
	let bytes = s.trim_end_matches('=').as_bytes();
	let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
	for chunk in bytes.chunks(4) {
		let mut n = 0u32;
		for (i, &c) in chunk.iter().enumerate() {
			n |= val(c)? << (18 - 6 * i);
		}
		out.push((n >> 16) as u8);
		if chunk.len() > 2 {
			out.push((n >> 8) as u8);
		}
		if chunk.len() > 3 {
			out.push(n as u8);
		}
	}
	Some(out)
}

pub fn run(argv: &[String]) -> ExitCode {
	crate::logging::init_stderr_only();
	match run_inner(argv) {
		Ok(()) => ExitCode::SUCCESS,
		Err(e) => {
			eprintln!("salt studio: {e}");
			ExitCode::FAILURE
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn guide_is_built_in() {
		assert!(GUIDE.starts_with("# Studio Link"));
		for tool in ["salt_status", "salt_query", "salt_apply", "salt_run", "salt_output", "salt_screenshot", "salt_playtest", "salt_import_file", "salt_import_from_blender"] {
			assert!(GUIDE.contains(tool), "guide misses {tool}");
		}
		assert!(USAGE.contains("salt studio guide"));
	}

	fn args(s: &[&str]) -> Args {
		parse(&s.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap()
	}

	#[test]
	fn parsing() {
		let a = args(&["--class", "Part", "--limit=5", "--commit", "x", "-e", "print(1)"]);
		assert_eq!(a.get("class"), Some("Part"));
		assert_eq!(a.num("limit").unwrap(), Some(5.0));
		assert!(a.has("commit"));
		assert_eq!(a.positional, ["x"]);
		assert_eq!(a.get("e"), Some("print(1)"));
		assert!(parse(&["--class".to_string()]).is_err());
		assert!(args(&["--limit", "x"]).num("limit").is_err());
	}

	#[test]
	fn commands_to_tools() {
		let (t, v) = tool_call("query", &args(&["--class", "BasePart", "--props", "Size, Color", "--limit", "10"])).unwrap();
		assert_eq!(t, "salt_query");
		assert_eq!(v, json!({"class": "BasePart", "properties": ["Size", "Color"], "limit": 10}));
		let (t, v) = tool_call("run", &args(&["-e", "return 1", "--target", "server"])).unwrap();
		assert_eq!((t.as_str(), v["code"].as_str(), v["target"].as_str()), ("salt_run", Some("return 1"), Some("server")));
		let (t, v) = tool_call("blender", &args(&["Cube", "Rock", "--commit"])).unwrap();
		assert_eq!(t, "salt_import_from_blender");
		assert_eq!(v, json!({"objects": ["Cube", "Rock"], "commit": true}));
		let (_, v) = tool_call("import", &args(&["rock.obj"])).unwrap();
		assert!(std::path::Path::new(v["path"].as_str().unwrap()).is_absolute());
		let (t, v) = tool_call("call", &args(&["salt_output", r#"{"level":"errors"}"#])).unwrap();
		assert_eq!((t.as_str(), &v), ("salt_output", &json!({"level": "errors"})));
		assert!(tool_call("frobnicate", &args(&[])).is_err());
		assert!(tool_call("playtest", &args(&[])).is_err());
	}

	#[test]
	fn base64_roundtrip() {
		for n in 0..20u8 {
			let data: Vec<u8> = (0..n).map(|i| i.wrapping_mul(37)).collect();
			assert_eq!(decode_base64(&super::super::client::base64(&data)).unwrap(), data);
		}
		assert_eq!(decode_base64("!!"), None);
	}
}
