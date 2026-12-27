use std::path::Path;

use crate::commands::Context;
use crate::config::expand_tilde;
use crate::prompt;
use crate::registry::Registry;
use crate::roots::{self, Locator};

fn count(number: usize, singular: &str, plural: &str) -> String {
	format!("{} {}", number, if number == 1 { singular } else { plural })
}

// gives a place the ID of a root that has lost its marker, or was restored elsewhere
fn reattach(
	context: Context,
	path: &Path,
	name: &str,
	force: bool,
) -> Result<(), Box<dyn std::error::Error>> {
	let Context { registry, db, locator, .. } = context;
	if locator.roots[name].retired.is_some() {
		return Err(format!("another root is already named {}, and is retired", name).into());
	}
	if let Some(other) = locator.connected().get(name) {
		return Err(format!(
			"another root is already named {}, at {}", name, other.display(),
		).into());
	}

	let keys = roots::scan(path)?.present;
	let mut recorded = 0;
	for key in registry.keys()? {
		if registry.load(&key)?.locations().any(|known| known == name) {
			recorded += 1;
		}
	}
	eprintln!(
		"{} is already a root, but is not connected; {} recorded there, and {} found at {}",
		name,
		count(recorded, "directory is", "directories are"),
		count(keys.len(), "marked directory was", "marked directories were"),
		path.display(),
	);
	let question = format!("does {} take the place of {}?", path.display(), name);
	if !force && !prompt::is_interactive() {
		return Err("--force is required, since stdin is not a terminal to confirm on".into());
	}
	if !force && !prompt::confirm_default_no(&question)? {
		eprintln!("cancelled");
		return Ok(());
	}

	let id = &locator.roots[name].id;
	let found: Vec<_> = keys.into_iter().map(|key| (key, name.to_string())).collect();
	let contents_root = (path == locator.contents_path).then_some(name);
	roots::write_id(path, id)?;
	let recorded = registry.record_found("roots add", &found, contents_root)
		.inspect_err(|_| {
			let _ = roots::remove_id(path);
		})?;
	db.remember_root(id, &path.to_string_lossy())?;
	eprintln!(
		"{} is now at {}; {} newly recorded there",
		name, path.display(), count(recorded.len(), "directory", "directories"),
	);
	Ok(())
}

pub fn add(
	context: Context,
	path: &Path,
	name: &str,
	force: bool,
) -> Result<(), Box<dyn std::error::Error>> {
	let Context { registry, db, locator, .. } = context;
	let path = std::fs::canonicalize(expand_tilde(path))
		.map_err(|error| format!("{}: {}", path.display(), error))?;
	let existing_id = roots::read_id(&path)?;
	if let Some(known) = locator.name_at(&path)? {
		if locator.roots[known].retired.is_some() {
			return Err(format!(
				"{} is retired as {}; to use it again, remove `retired` from roots.toml in the registry and commit that",
				path.display(), known,
			).into());
		}
		if known != name {
			return Err(format!("{} is already registered as {}", path.display(), known).into());
		}
		db.remember_root(&locator.roots[known].id, &path.to_string_lossy())?;
		eprintln!("{} is already registered; found it at {}", name, path.display());
		return Ok(());
	}
	if locator.roots.contains_key(name) && existing_id.is_none() {
		return reattach(context, &path, name, force);
	}
	if locator.roots.contains_key(name) {
		return Err(format!("another root is already named {}", name).into());
	}

	let keys = roots::scan(&path)?.present;
	let id = existing_id.clone().unwrap_or_else(roots::generate_id);
	if existing_id.is_none() {
		roots::write_id(&path, &id)?;
	}
	let recorded = registry.add_root(name, &id, &keys, path == locator.contents_path)
		.inspect_err(|_| {
			if existing_id.is_none() {
				let _ = roots::remove_id(&path);
			}
		})?;
	db.remember_root(&id, &path.to_string_lossy())?;
	eprintln!(
		"added {} at {}, and recorded {} director{} there",
		name, path.display(), recorded, if recorded == 1 { "y" } else { "ies" },
	);
	Ok(())
}

pub fn list(registry: &Registry, locator: &Locator) -> Result<(), Box<dyn std::error::Error>> {
	if locator.roots.is_empty() {
		eprintln!("no roots yet; add one with `sf roots add <PATH> --name <NAME>`");
		return Ok(());
	}
	let metas: Vec<_> = registry.keys()?.iter()
		.filter_map(|key| registry.load(key).ok())
		.collect();
	let width = locator.roots.keys().map(String::len).max().unwrap_or(0);
	for (name, root) in &locator.roots {
		let primaries = metas.iter()
			.filter(|meta| meta.primary.as_ref() == Some(name))
			.count();
		let replicas = metas.iter().filter(|meta| meta.replicas.contains(name)).count();
		let state = match (&root.retired, locator.connected().get(name)) {
			(Some(date), _) => format!("retired {}", date),
			(None, Some(path)) => format!("at {}", path.display()),
			(None, None) => "not connected".to_string(),
		};
		eprintln!(
			"  {:width$}  {} primary, {} replica{}, {}",
			name, primaries, replicas, if replicas == 1 { "" } else { "s" }, state,
		);
	}
	Ok(())
}

pub fn retire(registry: &Registry, name: &str) -> Result<(), Box<dyn std::error::Error>> {
	registry.retire_root(name)?;
	eprintln!("retired {}; its replicas no longer count", name);
	Ok(())
}
