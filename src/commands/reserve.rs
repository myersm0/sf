use std::path::Path;

use crate::config::expand_tilde;
use crate::keys;
use crate::registry::Registry;

pub fn run(registry: &Registry, root: &Path) -> Result<(), Box<dyn std::error::Error>> {
	let root = expand_tilde(root);
	let mut found = Vec::new();
	let entries = std::fs::read_dir(&root)
		.map_err(|error| format!("cannot list {}: {}", root.display(), error))?;
	for entry in entries {
		let entry = entry?;
		if entry.file_type()?.is_dir() {
			found.extend(keys::normalize(&entry.file_name().to_string_lossy()));
		}
	}
	found.sort();

	let fresh = registry.reserve(&found)?;
	eprintln!(
		"reserve: {} keyed director{} at {}, {} newly reserved",
		found.len(),
		if found.len() == 1 { "y" } else { "ies" },
		root.display(),
		fresh.len(),
	);
	Ok(())
}
