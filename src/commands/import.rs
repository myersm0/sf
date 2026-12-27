use std::path::{Path, PathBuf};

use toml::value::Datetime;

use crate::commands::fields::{require, Fields};
use crate::commands::Context;
use crate::config::{AppConfig, expand_tilde};
use crate::embed;
use crate::keys;
use crate::marker;
use crate::meta::validate;
use crate::prompt;
use crate::registry::Registry;
use crate::roots::Locator;

pub enum Origin<'a> {
	Existing { at: Option<Datetime> },
	Cloned(&'a str),
}

fn locate(
	config: &AppConfig,
	target: &str,
	path: Option<PathBuf>,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
	let as_given = expand_tilde(Path::new(target));
	if as_given.is_dir() {
		return Ok(std::fs::canonicalize(as_given)?);
	}
	let root = expand_tilde(&path.unwrap_or_else(|| config.contents_path.clone()));
	let in_root = root.join(target);
	if in_root.is_dir() {
		return Ok(std::fs::canonicalize(in_root)?);
	}
	Err(format!("no directory at {} or {}", as_given.display(), in_root.display()).into())
}

fn first_paragraph(text: &str) -> Option<String> {
	for block in text.split("\n\n") {
		let prose: Vec<&str> = block.lines()
			.map(|line| line.trim())
			.filter(|line| {
				!line.is_empty()
					&& !line.starts_with('#')
					&& !line.starts_with("![")
					&& !line.starts_with("[!")
					&& !line.starts_with("```")
			})
			.collect();
		if !prose.is_empty() {
			return Some(prose.join(" "));
		}
	}
	None
}

fn describe(dir: &Path) -> Option<String> {
	first_paragraph(&embed::read_readme(dir)?)
}

fn register_copy(
	registry: &Registry,
	locator: &Locator,
	dir_path: &Path,
	root: &Path,
	name: &str,
) -> Result<bool, Box<dyn std::error::Error>> {
	let marked_key = marker::read_key(dir_path)?;
	if let Some(key) = marked_key.filter(|key| registry.contains(key)) {
		if !name.eq_ignore_ascii_case(&key) {
			return Err(format!(
				"{} is marked as {}; rename it back to {} to register it",
				dir_path.display(), key, key,
			).into());
		}
		let root_name = locator.require_name_at(root)?;
		let recorded = registry.record_found(
			"import",
			&[(key.clone(), root_name.to_string())],
			locator.name_at(&locator.contents_path)?,
		)?;
		if recorded.is_empty() {
			eprintln!("{} is already recorded as being on {}", key, root_name);
		} else {
			eprintln!("recorded that {} is also on {}", key, root_name);
		}
		return Ok(true);
	}

	let Some(key) = keys::normalize(name).filter(|key| registry.contains(key)) else {
		return Ok(false);
	};
	let root_name = locator.require_name_at(root)?;
	if registry.load(&key)?.primary.as_deref() != Some(root_name) {
		return Err(format!(
			"{} is already registered, and {} has no marker to show that it is a copy of the registered directory rather than an older version",
			key, dir_path.display(),
		).into());
	}
	marker::write(dir_path, &key)?;
	eprintln!("restored the marker in {}", dir_path.display());
	Ok(true)
}

pub fn run(
	context: Context,
	target: &str,
	path: Option<PathBuf>,
	fields: Fields,
	at: Option<Datetime>,
	force: bool,
) -> Result<(), Box<dyn std::error::Error>> {
	let Context { registry, locator, config, .. } = context;
	registry.require_ready()?;
	let dir_path = locate(config, target, path)?;
	let (root, name) = split(&dir_path)?;
	if !register_copy(registry, locator, &dir_path, &root, &name)? {
		adopt(context, &dir_path, Origin::Existing { at }, fields, force)?;
	}
	Ok(())
}

fn split(dir_path: &Path) -> Result<(PathBuf, String), Box<dyn std::error::Error>> {
	let root = dir_path.parent()
		.ok_or_else(|| format!("{} has no parent directory", dir_path.display()))?;
	let name = dir_path.file_name()
		.ok_or_else(|| format!("{} has no directory name", dir_path.display()))?;
	Ok((root.to_path_buf(), name.to_string_lossy().to_string()))
}

fn is_same_directory(a: &Path, b: &Path) -> bool {
	matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

fn place(
	registry: &Registry,
	command: &'static str,
	from: &Path,
	to: &Path,
	key: &str,
	text: &str,
) -> Result<(), Box<dyn std::error::Error>> {
	if from != to {
		if to.exists() && !is_same_directory(from, to) {
			return Err(format!("{} already exists", to.display()).into());
		}
		std::fs::rename(from, to)?;
	}
	let had_marker = marker::read_key(to)?.is_some();
	let placed = if had_marker { Ok(()) } else { marker::write(to, key) }
		.and_then(|()| registry.insert(command, key, text));
	if placed.is_err() {
		if !had_marker {
			let _ = marker::remove(to);
		}
		if from != to {
			std::fs::rename(to, from)?;
		}
	}
	placed
}

fn settle_date(at: Option<Datetime>) -> Result<Datetime, Box<dyn std::error::Error>> {
	if let Some(at) = at {
		return Ok(at);
	}
	let today = jiff::Zoned::now().date().to_string();
	let answer = require("at", "created on", Some(&today))?;
	Ok(answer.parse().map_err(|_| format!("`{}` is not a date such as {}", answer, today))?)
}

pub fn adopt(
	context: Context,
	dir_path: &Path,
	origin: Origin,
	fields: Fields,
	force: bool,
) -> Result<(), Box<dyn std::error::Error>> {
	let Context { registry, db, locator, config } = context;
	let (root, name) = split(dir_path)?;
	let root_name = locator.require_name_at(&root)?;
	let own_key = keys::normalize(&name);

	let marked_key = marker::read_key(dir_path)?;
	if let Some(marked_key) = marked_key.filter(|key| own_key.as_ref() != Some(key)) {
		return Err(format!(
			"{} already carries a marker, for key {}", dir_path.display(), marked_key,
		).into());
	}

	let former_name = match origin {
		Origin::Cloned(name) => Some(name.to_string()),
		Origin::Existing { .. } => own_key.is_none().then(|| name.clone()),
	};
	let key = match own_key {
		Some(key) => key,
		None => keys::generate_unique(registry, &root)?,
	};
	let final_path = root.join(&key);
	if name != key {
		if root != locator.contents_path {
			return Err(format!(
				"{} is not named with a key, and sf only renames inside the contents root ({}); move it there first",
				dir_path.display(), locator.contents_path.display(),
			).into());
		}
		let question = format!("rename {} to {} and register it?", name, key);
		if !force && !prompt::confirm_default_no(&question)? {
			eprintln!("cancelled");
			return Ok(());
		}
	}

	let description = describe(dir_path).or_else(|| former_name.clone());
	let suggested_purpose = description.as_deref().map(|text| embed::truncate_text(text, 200));
	let mut meta = fields.compose(config, suggested_purpose)?;
	let command = match origin {
		Origin::Cloned(_) => "clone",
		Origin::Existing { at } => {
			meta.created.at = settle_date(at)?;
			"import"
		}
	};
	meta.created.from = former_name;
	meta.primary = Some(root_name.to_string());
	validate::require_sound(&validate::check(&meta))?;

	place(registry, command, dir_path, &final_path, &key, &toml::to_string(&meta)?)?;
	db.upsert_directory(&key, &meta)?;

	match &meta.created.from {
		Some(name) => eprintln!("imported {} as {} ({})", name, key, meta.purpose),
		None => eprintln!("imported {} ({})", key, meta.purpose),
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn headings_and_badges_are_skipped() {
		let readme = "# sf\n[![CI](https://example.com/badge.svg)](https://example.com)\n\nA CLI tool for managing directories.\n\nMore detail here.\n";
		assert_eq!(
			first_paragraph(readme).as_deref(),
			Some("A CLI tool for managing directories."),
		);
	}

	#[test]
	fn wrapped_lines_join_into_one_paragraph() {
		let readme = "Managing a flat hierarchy\nof directories, each with a key.\n\nSecond paragraph.\n";
		assert_eq!(
			first_paragraph(readme).as_deref(),
			Some("Managing a flat hierarchy of directories, each with a key."),
		);
	}

	#[test]
	fn a_readme_with_only_a_heading_yields_nothing() {
		assert_eq!(first_paragraph("# title\n"), None);
		assert_eq!(first_paragraph(""), None);
	}
}
