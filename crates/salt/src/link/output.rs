//! Studio's Output window, as Salt sees it in Studio's log files.
//!
//! The lines come from robloxlog, which reads Studio's logs from
//! outside Studio, so they are there even while Studio is frozen or a
//! playtest is running, when a plugin couldn't answer.

use std::collections::VecDeque;
use std::sync::Mutex;

use serde_json::{Value, json};

const CAPACITY: usize = 5000;
/// Longest message kept; longer ones are cut, marked with "…".
const MAX_TEXT: usize = 4000;

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
	pub seq: u64,
	pub time: String,
	/// "info", "warning" or "error".
	pub level: &'static str,
	pub text: String,
}

struct Ring {
	next: u64,
	entries: VecDeque<Entry>,
	/// The last line was kept, so its continuation lines belong to it.
	continuing: bool,
}

static OUTPUT: Mutex<Ring> = Mutex::new(Ring {
	next: 1,
	entries: VecDeque::new(),
	continuing: false,
});

/// Takes one raw Studio log line:
/// `time,runtime,thread,flags[,level] [Channel] message`.
pub fn push_line(line: &str) {
	let mut ring = OUTPUT.lock().unwrap();
	push(&mut ring, line);
}

fn cut(s: &mut String) {
	if s.len() > MAX_TEXT {
		let mut end = MAX_TEXT;
		while !s.is_char_boundary(end) {
			end -= 1;
		}
		s.truncate(end);
		s.push('…');
	}
}

fn push(ring: &mut Ring, line: &str) {
	let line = line.trim_end_matches(['\r', '\n']);
	let mut parts = line.splitn(4, ',');
	let (Some(time), Some(_), Some(_), Some(rest)) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
		// A message that spans lines continues the entry before it.
		if ring.continuing
			&& let Some(last) = ring.entries.back_mut()
			&& last.text.len() < MAX_TEXT
		{
			last.text.push('\n');
			last.text.push_str(line);
			cut(&mut last.text);
		}
		return;
	};
	ring.continuing = false;
	let Some(i) = rest.find(" [") else { return };
	let level = rest[..i].split_once(',').map(|(_, l)| l).unwrap_or("Info");
	let msg = &rest[i + 1..];
	// Engine messages are Output; print/warn from scripts and plugins are
	// CreatorOutput.
	let output = msg.strip_prefix("[FLog::Output] ").or_else(|| msg.strip_prefix("[FLog::CreatorOutput] "));
	let (level, text) = if let Some(t) = output {
		let level = match level {
			"Error" => "error",
			"Warning" => "warning",
			_ => "info",
		};
		(level, t)
	} else if let Some(t) = msg.strip_prefix("[FLog::CreatorError] ") {
		("error", t)
	} else if let Some(t) = msg.strip_prefix("[FLog::CreatorWarning] ") {
		("warning", t)
	} else {
		return;
	};
	let mut text = text.to_owned();
	cut(&mut text);
	let seq = ring.next;
	ring.next += 1;
	if ring.entries.len() == CAPACITY {
		ring.entries.pop_front();
	}
	ring.entries.push_back(Entry {
		seq,
		time: time.to_owned(),
		level,
		text,
	});
	ring.continuing = true;
}

pub struct Query<'a> {
	/// Only entries after this sequence number.
	pub since: u64,
	pub limit: usize,
	/// "all", "warnings" (warnings and errors) or "errors".
	pub level: &'a str,
	pub contains: Option<&'a str>,
}

/// The newest entries that match, oldest first, and the sequence number
/// to pass as `since` next time.
pub fn query(q: &Query) -> Value {
	let ring = OUTPUT.lock().unwrap();
	select(&ring, q)
}

fn select(ring: &Ring, q: &Query) -> Value {
	let needle = q.contains.map(str::to_lowercase);
	let keep = |e: &&Entry| {
		e.seq > q.since
			&& match q.level {
				"errors" => e.level == "error",
				"warnings" => e.level != "info",
				_ => true,
			} && needle.as_ref().is_none_or(|n| e.text.to_lowercase().contains(n))
	};
	let mut hits: Vec<&Entry> = ring.entries.iter().rev().filter(keep).take(q.limit.max(1)).collect();
	hits.reverse();
	let entries: Vec<Value> = hits
		.iter()
		.map(|e| json!({"seq": e.seq, "time": e.time, "level": e.level, "text": e.text}))
		.collect();
	json!({
		"entries": entries,
		"next_since": ring.next - 1,
		"note": "Studio's Output, read from its log files by Salt. Pass next_since as since to get only newer lines.",
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	fn ring() -> Ring {
		Ring {
			next: 1,
			entries: VecDeque::new(),
			continuing: false,
		}
	}

	#[test]
	fn keeps_output_lines() {
		let mut r = ring();
		push(&mut r, "2026-11-29T01:24:26.478Z,0.47,00c0,6 [FLog::Output] hello world\r");
		push(&mut r, "2026-11-29T01:24:26.480Z,0.48,01bc,6,Warning [FLog::Output] careful");
		push(&mut r, "2026-11-29T01:24:26.481Z,0.48,01bc,6,Error [FLog::CreatorError] Error: boom");
		push(&mut r, "2026-11-29T01:24:26.482Z,0.48,01bc,6 [FLog::Network] noise");
		push(&mut r, "2026-11-29T01:24:26.483Z,0.48,01bc,6,Warning [FLog::CreatorWarning] Warning: meh");
		push(&mut r, "2026-12-05T02:41:17.462Z,25.46,01d4,6,Info [FLog::CreatorOutput] SaltLink: connected to Salt (edit)");
		let all: Vec<_> = r.entries.iter().map(|e| (e.level, e.text.as_str())).collect();
		assert_eq!(
			all,
			[("info", "hello world"), ("warning", "careful"), ("error", "Error: boom"), ("warning", "Warning: meh"), ("info", "SaltLink: connected to Salt (edit)")]
		);
		assert_eq!(r.entries[0].time, "2026-11-29T01:24:26.478Z");
	}

	#[test]
	fn continuation_lines() {
		let mut r = ring();
		push(&mut r, "t,1,2,6 [FLog::Output] first line");
		push(&mut r, "second line");
		push(&mut r, "t,1,2,6 [FLog::Network] skipped");
		push(&mut r, "not appended to anything");
		assert_eq!(r.entries.len(), 1);
		assert_eq!(r.entries[0].text, "first line\nsecond line");
	}

	#[test]
	fn filters_and_since() {
		let mut r = ring();
		for i in 0..10 {
			let level = if i % 3 == 0 { ",Error" } else { "" };
			push(&mut r, &format!("t,1,2,6{level} [FLog::Output] line {i}"));
		}
		let q = |since, limit, level, contains| select(&r, &Query { since, limit, level, contains });
		let v = q(0, 3, "all", None);
		let texts: Vec<_> = v["entries"].as_array().unwrap().iter().map(|e| e["text"].as_str().unwrap()).collect();
		assert_eq!(texts, ["line 7", "line 8", "line 9"]);
		assert_eq!(v["next_since"], 10);
		assert_eq!(q(0, 100, "errors", None)["entries"].as_array().unwrap().len(), 4);
		assert_eq!(q(8, 100, "all", None)["entries"].as_array().unwrap().len(), 2);
		assert_eq!(q(0, 100, "all", Some("LINE 5"))["entries"][0]["seq"], 6);
		assert_eq!(q(10, 100, "all", None)["entries"].as_array().unwrap().len(), 0);
	}

	#[test]
	fn bounded() {
		let mut r = ring();
		for i in 0..CAPACITY + 5 {
			push(&mut r, &format!("t,1,2,6 [FLog::Output] {i}"));
		}
		assert_eq!(r.entries.len(), CAPACITY);
		assert_eq!(r.entries[0].text, "5");
		push(&mut r, &format!("t,1,2,6 [FLog::Output] {}", "é".repeat(MAX_TEXT)));
		let last = &r.entries.back().unwrap().text;
		assert!(last.len() <= MAX_TEXT + '…'.len_utf8() && last.ends_with('…'));
	}
}
