use crate::config::AppConfig;
use crate::keys;
use crate::meta::{validate, DirMeta};
use crate::registry::Registry;
use crate::roots::{self, Root, Roots};

pub struct Started {
	pub registry: Registry,
	pub key: String,
	pub meta: DirMeta,
}

pub fn run(
	config: &AppConfig,
	purpose: String,
	root_name: &str,
) -> Result<Started, Box<dyn std::error::Error>> {
	if let Some(key) = &config.registry {
		return Err(format!(
			"the registry is already set to {} in {}; remove that line to start another",
			key, AppConfig::path()?.display(),
		).into());
	}
	let by = config.resolve_creator().unwrap_or_default();
	let mut meta = DirMeta::new(purpose, by, Vec::new())?;
	meta.primary = Some(root_name.to_string());
	validate::require_sound(&validate::check(&meta))?;

	std::fs::create_dir_all(&config.contents_path)?;
	let root = std::fs::canonicalize(&config.contents_path)?;
	let key = std::iter::repeat_with(keys::generate)
		.find(|key| !root.join(key).exists())
		.ok_or("failed to generate a key")?;
	let path = root.join(&key);
	let existing_id = roots::read_id(&root)?;
	let id = existing_id.clone().unwrap_or_else(roots::generate_id);
	let roots = Roots::from([(root_name.to_string(), Root { id: id.clone(), retired: None })]);
	if existing_id.is_none() {
		roots::write_id(&root, &id)?;
	}
	let registry = Registry::create(&path, &key, &toml::to_string(&meta)?, &roots)
		.inspect_err(|_| {
			if existing_id.is_none() {
				let _ = roots::remove_id(&root);
			}
		})?;
	AppConfig::set_registry(&key).map_err(|error| format!(
		"created a registry at {}, but could not update the config, so add `registry = \"{}\"` to it: {}",
		path.display(), key, error,
	))?;

	println!("{}", path.display());
	eprintln!("started registry {} and set it in {}", key, AppConfig::path()?.display());
	Ok(Started { registry, key, meta })
}
