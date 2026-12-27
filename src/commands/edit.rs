use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::commands::Context;
use crate::embed::{self, EmbeddingIdentity};
use crate::meta::{validate, DirMeta};
use crate::prompt;
use crate::roots::Roots;

fn parse_sound(
	text: &str,
	dir: Option<&Path>,
	roots: &Roots,
) -> Result<DirMeta, Box<dyn std::error::Error>> {
	let meta = DirMeta::parse(text)?;
	let mut findings = match dir {
		Some(dir) => validate::check_in_directory(&meta, dir),
		None => validate::check(&meta),
	};
	findings.extend(validate::check_roots(&meta, roots));
	validate::require_sound(&findings)?;
	Ok(meta)
}

fn write_draft(key: &str, text: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
	let path = std::env::temp_dir().join(format!("sf-{}-{}.toml", key, std::process::id()));
	OpenOptions::new()
		.write(true)
		.create_new(true)
		.mode(0o600)
		.open(&path)
		.and_then(|mut file| file.write_all(text.as_bytes()))
		.map_err(|error| format!("{}: {}", path.display(), error))?;
	Ok(path)
}

// run by a shell, as git does, so that $EDITOR can include arguments
fn open_editor(path: &Path) -> Result<(), Box<dyn std::error::Error>> {
	let editor = std::env::var("EDITOR").ok()
		.filter(|editor| !editor.trim().is_empty())
		.unwrap_or_else(|| "vi".to_string());
	let status = Command::new("sh")
		.arg("-c")
		.arg(format!("{} \"$@\"", editor))
		.arg(&editor)
		.arg(path)
		.status()?;
	if !status.success() {
		return Err(format!("`{}` failed, so nothing was changed", editor).into());
	}
	Ok(())
}

// returns nothing if the text was left as it was
fn revise(
	draft: &Path,
	before: &str,
	dir: Option<&Path>,
	roots: &Roots,
) -> Result<Option<(DirMeta, String)>, Box<dyn std::error::Error>> {
	loop {
		open_editor(draft)?;
		let after = std::fs::read_to_string(draft)?;
		if before == after {
			return Ok(None);
		}
		match parse_sound(&after, dir, roots) {
			Ok(meta) => return Ok(Some((meta, after))),
			Err(error) => eprintln!("{}", error),
		}
		if !prompt::is_interactive() || !prompt::confirm("fix in editor?")? {
			return Err("the edit was discarded, so nothing was changed".into());
		}
	}
}

pub fn run(
	context: Context,
	key: &str,
) -> Result<(), Box<dyn std::error::Error>> {
	let Context { registry, db, locator, config } = context;
	if !registry.contains(key) {
		return Err(format!("key not found: {}", key).into());
	}
	registry.require_editable(key)?;

	let dir_path = locator.find_key(key);
	let before = std::fs::read_to_string(registry.key_path(key))?;
	let draft = write_draft(key, &before)?;
	let revised = revise(&draft, &before, dir_path.as_deref(), &locator.roots);
	let Ok(Some((meta, after))) = revised else {
		let _ = std::fs::remove_file(&draft);
		if revised?.is_none() {
			eprintln!("no changes");
		}
		return Ok(());
	};
	registry.replace("edit", key, &before, &after)
		.map_err(|error| format!("{}; your edit is kept at {}", error, draft.display()))?;
	std::fs::remove_file(&draft)?;
	db.upsert_directory(key, &meta)?;
	eprintln!("updated metadata for {}", key);

	let Some(dir_path) = dir_path else {
		eprintln!("  not re-embedding: no accessible location for {}", key);
		return Ok(());
	};
	let content = embed::gather_text(&dir_path, &meta);
	let hash = embed::compute_content_hash(&content.text);
	let state = db.get_embedding_state(key)?;
	let identity = EmbeddingIdentity::from_config(config);

	if state.is_current(&hash, &identity) {
		return Ok(());
	}
	eprint!("  re-embedding...");
	match embed::build_client(config).and_then(|client| client.embed(&content.text)) {
		Ok(embedding) => {
			let bytes = embed::embedding_to_bytes(&embedding);
			db.set_embedding(key, &bytes, &identity, &hash, content.has_docs)?;
			eprintln!(" ok");
		}
		Err(error) => eprintln!(" left for the next `sf sync`: {}", error),
	}
	Ok(())
}
