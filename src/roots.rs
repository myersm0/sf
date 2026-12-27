use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use toml::value::Datetime;

use crate::config::AppConfig;
use crate::db::Database;
use crate::keys;
use crate::marker;
use crate::meta::current_schema;
use crate::registry::Registry;

#[allow(non_upper_case_globals)]
const marker_filename: &str = ".sf-root";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Root {
	pub id: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub retired: Option<Datetime>,
}

pub type Roots = BTreeMap<String, Root>;

#[derive(Serialize, Deserialize)]
struct RootMarker {
	schema: u32,
	id: String,
}

pub fn parse_name(text: &str) -> Result<String, String> {
	let is_plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
	if text.is_empty() || !text.chars().all(is_plain) {
		return Err("a root's name is made of letters, digits, `-` and `_`".to_string());
	}
	Ok(text.to_string())
}

pub fn generate_id() -> String {
	let bits: u128 = rand::random();
	let hex = format!("{:032x}", bits);
	format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

pub fn read_id(dir: &Path) -> Result<Option<String>, Box<dyn std::error::Error>> {
	let path = dir.join(marker_filename);
	let text = match std::fs::read_to_string(&path) {
		Ok(text) => text,
		Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
		Err(error) => return Err(format!("{}: {}", path.display(), error).into()),
	};
	let marker: RootMarker = toml::from_str(&text)
		.map_err(|error| format!("{}: {}", path.display(), error.message()))?;
	if marker.schema != current_schema {
		return Err(format!("{}: unsupported schema {}", path.display(), marker.schema).into());
	}
	Ok(Some(marker.id))
}

pub fn write_id(dir: &Path, id: &str) -> Result<(), Box<dyn std::error::Error>> {
	let marker = RootMarker { schema: current_schema, id: id.to_string() };
	OpenOptions::new()
		.write(true)
		.create_new(true)
		.open(dir.join(marker_filename))
		.and_then(|mut file| file.write_all(toml::to_string(&marker).unwrap().as_bytes()))
		.map_err(|error| format!("could not mark {} as a root: {}", dir.display(), error).into())
}

pub fn remove_id(dir: &Path) -> std::io::Result<()> {
	std::fs::remove_file(dir.join(marker_filename))
}

pub fn name_of<'a>(roots: &'a Roots, id: &str) -> Option<&'a str> {
	roots.iter().find(|(_, root)| root.id == id).map(|(name, _)| name.as_str())
}

#[derive(Default)]
pub struct RootScan {
	pub present: Vec<String>,
	pub renamed: Vec<(String, String)>,
	pub unmarked: Vec<String>,
	pub unreadable: Vec<String>,
}

pub fn scan(root: &Path) -> Result<RootScan, Box<dyn std::error::Error>> {
	let mut scan = RootScan::default();
	for entry in std::fs::read_dir(root)? {
		let entry = entry?;
		if !entry.file_type()?.is_dir() {
			continue;
		}
		let name = entry.file_name().to_string_lossy().to_string();
		match marker::read_key(&entry.path()) {
			Ok(Some(key)) if name.eq_ignore_ascii_case(&key) => scan.present.push(key),
			Ok(Some(key)) => scan.renamed.push((key, name)),
			Ok(None) => scan.unmarked.extend(keys::normalize(&name)),
			Err(error) => scan.unreadable.push(error.to_string()),
		}
	}
	scan.present.sort();
	Ok(scan)
}

fn subdirectories(dir: &Path) -> Vec<PathBuf> {
	let Ok(entries) = std::fs::read_dir(dir) else {
		return Vec::new();
	};
	entries.flatten()
		.filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
		.map(|entry| entry.path())
		.collect()
}

pub struct Locator<'a> {
	registry: &'a Registry,
	db: &'a Database,
	config: &'a AppConfig,
	pub contents_path: PathBuf,
	pub roots: Roots,
	connected: OnceCell<BTreeMap<String, PathBuf>>,
}

impl<'a> Locator<'a> {
	pub fn new(
		registry: &'a Registry,
		db: &'a Database,
		config: &'a AppConfig,
	) -> Result<Self, Box<dyn std::error::Error>> {
		Ok(Self {
			registry,
			db,
			config,
			contents_path: std::fs::canonicalize(&config.contents_path)?,
			roots: registry.roots()?,
			connected: OnceCell::new(),
		})
	}

	pub fn name_at(&self, path: &Path) -> Result<Option<&str>, Box<dyn std::error::Error>> {
		Ok(read_id(path)?.and_then(|id| name_of(&self.roots, &id)))
	}

	pub fn require_name_at(&self, path: &Path) -> Result<&str, Box<dyn std::error::Error>> {
		let name = self.name_at(path)?.ok_or_else(|| self.explain_unknown(path))?;
		if self.roots[name].retired.is_some() {
			return Err(format!("{} is retired", name).into());
		}
		Ok(name)
	}

	pub fn explain_unknown(&self, path: &Path) -> String {
		let advice = match self.displaced_root().filter(|_| path == self.contents_path) {
			Some(name) => format!(
				"if it has taken the place of {}, which is not connected, run `sf roots add {:?} --name {}`; otherwise add it under a new name",
				name, path, name,
			),
			None => format!("add it with `sf roots add {:?} --name <NAME>`", path),
		};
		format!("{} is not one of the registry's roots; {}", path.display(), advice)
	}

	// the registry's own primary was in the contents root when it was last written to
	fn displaced_root(&self) -> Option<String> {
		self.registry.load(self.config.registry.as_ref()?).ok()?.primary
			.filter(|name| self.roots.get(name).is_some_and(|root| root.retired.is_none()))
			.filter(|name| !self.connected().contains_key(name))
	}

	pub fn connected(&self) -> &BTreeMap<String, PathBuf> {
		self.connected.get_or_init(|| self.find_connected())
	}

	pub fn find_key(&self, key: &str) -> Option<PathBuf> {
		let in_contents = self.contents_path.join(key);
		if in_contents.is_dir() {
			return Some(in_contents);
		}
		let meta = self.registry.load(key).ok()?;
		let path_on = |name: &String| self.connected().get(name).map(|root| root.join(key));
		let primary = meta.primary.as_ref().and_then(path_on).filter(|path| path.is_dir());
		primary.or_else(|| {
			meta.replicas.iter().filter_map(path_on).find(|path| marker::is_for(path, key))
		})
	}

	// drives are only searched when some root isn't where it was last seen
	fn find_connected(&self) -> BTreeMap<String, PathBuf> {
		let mut found = BTreeMap::new();
		self.claim(&self.contents_path, &mut found);
		for path in self.db.root_paths().unwrap_or_default() {
			self.claim(Path::new(&path), &mut found);
		}
		let is_missing = |found: &BTreeMap<String, PathBuf>| {
			self.roots.iter()
				.any(|(name, root)| root.retired.is_none() && !found.contains_key(name))
		};
		for volume in self.config.volume_paths.iter().flat_map(|path| subdirectories(path)) {
			if !is_missing(&found) {
				break;
			}
			if volume.join(marker_filename).exists() {
				self.claim(&volume, &mut found);
				continue;
			}
			for path in subdirectories(&volume) {
				self.claim(&path, &mut found);
			}
		}
		found
	}

	fn claim(&self, path: &Path, found: &mut BTreeMap<String, PathBuf>) {
		let Ok(path) = std::fs::canonicalize(path) else {
			return;
		};
		let Ok(Some(id)) = read_id(&path) else {
			return;
		};
		let Some(name) = name_of(&self.roots, &id) else {
			return;
		};
		match found.get(name) {
			None => {
				let _ = self.db.remember_root(&id, &path.to_string_lossy());
				found.insert(name.to_string(), path);
			}
			Some(other) if *other != path => eprintln!(
				"  warning: {} and {} are both marked as {}; using the first",
				other.display(), path.display(), name,
			),
			Some(_) => {}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn ids_are_distinct_and_shaped_like_uuids() {
		let id = generate_id();
		let lengths: Vec<usize> = id.split('-').map(str::len).collect();
		assert_eq!(lengths, [8, 4, 4, 4, 12]);
		assert_ne!(id, generate_id());
	}

	#[test]
	fn names_are_plain_words() {
		assert!(parse_name("samsung-a").is_ok());
		assert!(parse_name("Seagate_6TB").is_ok());
		assert!(parse_name("").is_err());
		assert!(parse_name("my drive").is_err());
		assert!(parse_name("a.b").is_err());
	}
}
