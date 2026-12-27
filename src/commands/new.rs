use std::path::PathBuf;

use crate::commands::fields::Fields;
use crate::commands::Context;
use crate::config::expand_tilde;
use crate::keys;
use crate::marker;

pub fn run(
	context: Context,
	fields: Fields,
	path: Option<PathBuf>,
) -> Result<(), Box<dyn std::error::Error>> {
	let Context { registry, db, locator, config } = context;
	registry.require_ready()?;
	let mut meta = fields.compose(config, None)?;

	let root = expand_tilde(&path.unwrap_or_else(|| config.contents_path.clone()));
	let root = std::fs::canonicalize(&root)
		.map_err(|error| format!("{}: {}", root.display(), error))?;
	meta.primary = Some(locator.require_name_at(&root)?.to_string());
	let key = keys::generate_unique(registry, &root)?;
	let dir_path = root.join(&key);
	std::fs::create_dir(&dir_path)?;
	let registered = marker::write(&dir_path, &key)
		.and_then(|()| registry.insert("new", &key, &toml::to_string(&meta)?));
	if let Err(error) = registered {
		std::fs::remove_dir_all(&dir_path)?;
		return Err(error);
	}

	db.upsert_directory(&key, &meta)?;

	println!("{}", dir_path.display());
	eprintln!("created {} ({})", key, meta.purpose);

	Ok(())
}
