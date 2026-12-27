use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};

use jiff::{Timestamp, Unit};

use crate::keys;
use crate::meta;

pub type Backups = BTreeMap<String, Timestamp>;

fn shell(command: &str, dir: &Path, root: &Path) -> Command {
	let mut shell = Command::new("sh");
	shell.arg("-c").arg(command).current_dir(dir).env("SF_ROOT", root);
	shell
}

fn require_success(status: ExitStatus) -> Result<(), String> {
	match status.code() {
		Some(0) => Ok(()),
		Some(code) => Err(format!("exit code {}", code)),
		None => Err("ended by a signal".to_string()),
	}
}

pub fn push(command: &str, key: &str, primary: &Path, root: &Path) -> Result<(), String> {
	// sf's own stdout is for paths that a shell captures
	let status = shell(command, primary, root)
		.env("SF_KEY", key)
		.stdout(std::io::stderr())
		.status()
		.map_err(|error| error.to_string())?;
	require_success(status)
}

// returns the time of each key's newest backup
pub fn list(command: &str, root: &Path) -> Result<Backups, String> {
	let output = shell(command, root, root)
		.stderr(Stdio::inherit())
		.output()
		.map_err(|error| error.to_string())?;
	require_success(output.status)?;
	parse_listing(&String::from_utf8_lossy(&output.stdout))
}

fn parse_listing(text: &str) -> Result<Backups, String> {
	let mut newest = Backups::new();
	for line in text.lines() {
		let (name, time) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
		let Some(key) = keys::normalize(name) else {
			continue;
		};
		let time = meta::instant(time.trim())
			.ok_or_else(|| format!("expected a key and a time, but got `{}`", line))?;
		newest.entry(key)
			.and_modify(|known| *known = time.max(*known))
			.or_insert(time);
	}
	Ok(newest)
}

pub fn describe_age(time: Timestamp, now: Timestamp) -> String {
	let minutes = now.since(time)
		.and_then(|span| span.total(Unit::Minute))
		.map_or(0, |minutes| minutes.max(0.0) as i64);
	let (count, unit) = match minutes {
		0..=119 => (minutes, "minute"),
		120..=2879 => (minutes / 60, "hour"),
		_ => (minutes / 1440, "day"),
	};
	format!("{} {}{}", count, unit, if count == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
	use super::*;

	fn time(text: &str) -> Timestamp {
		text.parse().unwrap()
	}

	#[test]
	fn the_newest_backup_of_each_key_is_kept() {
		let listed = parse_listing(
			"aaaaaa\t2026-12-24T10:00:00.123456789-05:00\n\
			AAAAAA\t2026-12-25T10:00:00-05:00\n\
			aaaaaa\t2026-12-23T10:00:00Z\n\
			bbbbbb 2026-12-20T00:00:00Z\n",
		).unwrap();
		assert_eq!(listed.len(), 2);
		assert_eq!(listed["aaaaaa"], time("2026-12-25T15:00:00Z"));
	}

	#[test]
	fn lines_without_a_key_are_skipped_but_a_key_needs_a_time() {
		let listed = parse_listing("\t2026-12-24T10:00:00Z\nlatest\t2026-12-24T10:00:00Z\n\n");
		assert!(listed.unwrap().is_empty());
		assert!(parse_listing("aaaaaa\n").is_err());
		assert!(parse_listing("aaaaaa\tyesterday\n").is_err());
	}

	#[test]
	fn ages_are_rounded_down_to_a_readable_unit() {
		let now = time("2026-12-25T12:00:00Z");
		assert_eq!(describe_age(time("2026-12-25T11:59:00Z"), now), "1 minute");
		assert_eq!(describe_age(time("2026-12-25T09:01:00Z"), now), "2 hours");
		assert_eq!(describe_age(time("2026-12-01T00:00:00Z"), now), "24 days");
		assert_eq!(describe_age(time("2026-12-25T13:00:00Z"), now), "0 minutes");
	}
}
