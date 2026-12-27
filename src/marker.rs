use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::keys;
use crate::meta::current_schema;

#[allow(non_upper_case_globals)]
pub const filename: &str = ".sf";

#[derive(Debug, Serialize, Deserialize)]
struct Marker {
	schema: u32,
	key: String,
}

pub fn read_key(dir: &Path) -> Result<Option<String>, Box<dyn std::error::Error>> {
	let path = dir.join(filename);
	let unusable = |reason: String| format!("{} is not a usable sf marker: {}", path.display(), reason);
	let text = match std::fs::read_to_string(&path) {
		Ok(text) => text,
		Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
		Err(error) => return Err(unusable(error.to_string()).into()),
	};
	let marker: Marker = toml::from_str(&text)
		.map_err(|error| unusable(error.message().to_string()))?;
	if marker.schema != current_schema {
		return Err(unusable(format!("unsupported schema {}", marker.schema)).into());
	}
	if !keys::is_valid(&marker.key) {
		return Err(unusable(format!("`{}` is not a key", marker.key)).into());
	}
	Ok(Some(marker.key))
}

pub fn is_for(dir: &Path, key: &str) -> bool {
	read_key(dir).is_ok_and(|found| found.as_deref() == Some(key))
}

pub fn compose(key: &str) -> Result<String, Box<dyn std::error::Error>> {
	let marker = Marker { schema: current_schema, key: key.to_string() };
	Ok(toml::to_string(&marker)?)
}

pub fn write(dir: &Path, key: &str) -> Result<(), Box<dyn std::error::Error>> {
	OpenOptions::new()
		.write(true)
		.create_new(true)
		.open(dir.join(filename))?
		.write_all(compose(key)?.as_bytes())?;
	Ok(())
}

pub fn remove(dir: &Path) -> std::io::Result<()> {
	std::fs::remove_file(dir.join(filename))
}
