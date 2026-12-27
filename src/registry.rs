use std::collections::{BTreeMap, HashSet};
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use toml::value::Datetime;
use toml_edit::DocumentMut;

use crate::git;
use crate::interrupt;
use crate::keys;
use crate::marker;
use crate::meta::{with_primary, with_replica, DirMeta};
use crate::roots::Roots;

#[allow(non_upper_case_globals)]
const reserved_log: &str = "reserved.log";
#[allow(non_upper_case_globals)]
const roots_file: &str = "roots.toml";

#[allow(non_upper_case_globals)]
const operations_under_way: [(&str, &str); 5] = [
	("MERGE_HEAD", "merge"),
	("CHERRY_PICK_HEAD", "cherry-pick"),
	("REVERT_HEAD", "revert"),
	("rebase-merge", "rebase"),
	("rebase-apply", "rebase"),
];

#[allow(non_upper_case_globals)]
const readme: &str = "\
# sf registry

This repository holds the metadata and history of directories managed by \
[sf](https://github.com/myersm0/sf). Each directory has a file in `keys/`, named for its \
key, and `roots.toml` lists the places that hold copies of them. The keys in `reserved.log` belong to directories that haven't been registered, and sf \
never generates them for new ones.

sf makes one commit for each change. After editing anything by hand, commit it and run \
`sf sync`.
";

pub struct Registry {
	path: PathBuf,
}

struct Change {
	path: String,
	before: Option<String>,
	after: String,
}

struct Action {
	command: &'static str,
	summary: String,
	key: Option<String>,
	root: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
	Primary,
	Replica,
}

impl Action {
	fn on_key(command: &'static str, key: &str) -> Self {
		Self {
			command,
			summary: format!("{} {}", command, key),
			key: Some(key.to_string()),
			root: None,
		}
	}

	fn on_root(command: &'static str, name: &str) -> Self {
		Self {
			command,
			summary: format!("{} {}", command, name),
			key: None,
			root: Some(name.to_string()),
		}
	}

	fn trailers(&self) -> String {
		let key = self.key.iter().map(|key| format!("\nSf-Key: {}", key));
		let root = self.root.iter().map(|name| format!("\nSf-Root: {}", name));
		format!("Sf-Command: {}{}", self.command, key.chain(root).collect::<String>())
	}
}

fn key_file(key: &str) -> String {
	format!("keys/{}.toml", key)
}

fn paths_of(changes: &[Change]) -> Vec<&str> {
	changes.iter().map(|change| change.path.as_str()).collect()
}

fn reserved_key(line: &str) -> Option<String> {
	match line.split_whitespace().collect::<Vec<_>>()[..] {
		[_, "reserve", key] => keys::normalize(key),
		_ => None,
	}
}

impl Registry {
	pub fn open(path: &Path) -> Result<Self, Box<dyn std::error::Error>> {
		if !path.join(".git").is_dir() {
			return Err(format!(
				"there is no registry at {}; `git clone` it there, or correct `registry` in the config",
				path.display(),
			).into());
		}
		let registry = Self { path: path.to_path_buf() };
		if !marker::read_key(path)?.is_some_and(|key| registry.contains(&key)) {
			return Err(format!(
				"{} is a git repository, but not a registry; correct `registry` in the config",
				path.display(),
			).into());
		}
		Ok(registry)
	}

	pub fn create(
		path: &Path,
		key: &str,
		text: &str,
		roots: &Roots,
	) -> Result<Self, Box<dyn std::error::Error>> {
		let roots_text = toml::to_string(roots)?;
		std::fs::create_dir(path)?;
		let registry = Self { path: path.to_path_buf() };
		let started = git::run(path, &["init", "-q"])
			.and_then(|()| marker::compose(key))
			.and_then(|marker_text| {
				let files = [
					(".gitattributes", "*.log merge=union\n"),
					(".gitignore", ".DS_Store\n"),
					("README.md", readme),
					(roots_file, &roots_text),
					(marker::filename, &marker_text),
					(&key_file(key), text),
				];
				let changes = files.map(|(path, after)| Change {
					path: path.to_string(),
					before: None,
					after: after.to_string(),
				});
				registry.commit(&Action::on_key("init", key), &changes)
			});
		if let Err(error) = started {
			std::fs::remove_dir_all(path)?;
			return Err(error);
		}
		Ok(registry)
	}

	pub fn key_path(&self, key: &str) -> PathBuf {
		self.path.join(key_file(key))
	}

	pub fn contains(&self, key: &str) -> bool {
		self.key_path(key).is_file()
	}

	pub fn keys(&self) -> Result<Vec<String>, Box<dyn std::error::Error>> {
		let entries = match std::fs::read_dir(self.path.join("keys")) {
			Ok(entries) => entries,
			Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
			Err(error) => return Err(error.into()),
		};
		let mut found = Vec::new();
		for entry in entries {
			let name = entry?.file_name().to_string_lossy().to_string();
			if let Some(key) = name.strip_suffix(".toml").filter(|key| keys::is_valid(key)) {
				found.push(key.to_string());
			}
		}
		found.sort();
		Ok(found)
	}

	pub fn load(&self, key: &str) -> Result<DirMeta, Box<dyn std::error::Error>> {
		if !self.contains(key) {
			return Err(format!("key not found: {}", key).into());
		}
		DirMeta::parse(&std::fs::read_to_string(self.key_path(key))?)
			.map_err(|error| format!("{}: {}", self.key_path(key).display(), error).into())
	}

	pub fn insert(
		&self,
		command: &'static str,
		key: &str,
		text: &str,
	) -> Result<(), Box<dyn std::error::Error>> {
		let _lock = self.lock()?;
		if self.contains(key) {
			return Err(format!("{} is already registered", key).into());
		}
		self.commit(&Action::on_key(command, key), &[Change {
			path: key_file(key),
			before: None,
			after: text.to_string(),
		}])
	}

	pub fn replace(
		&self,
		command: &'static str,
		key: &str,
		before: &str,
		after: &str,
	) -> Result<(), Box<dyn std::error::Error>> {
		let _lock = self.lock()?;
		if self.read_optional(&key_file(key))?.as_deref() != Some(before) {
			return Err(format!("{} was changed by something else meanwhile", key_file(key)).into());
		}
		self.commit(&Action::on_key(command, key), &[Change {
			path: key_file(key),
			before: Some(before.to_string()),
			after: after.to_string(),
		}])
	}

	pub fn roots(&self) -> Result<Roots, Box<dyn std::error::Error>> {
		toml::from_str(&self.read_optional(roots_file)?.unwrap_or_default())
			.map_err(|error| format!("{}: {}", self.path.join(roots_file).display(), error).into())
	}

	// returns the number of keys recorded as being there
	pub fn add_root(
		&self,
		name: &str,
		id: &str,
		keys: &[String],
		is_contents: bool,
	) -> Result<usize, Box<dyn std::error::Error>> {
		let _lock = self.lock()?;
		let before = self.read_optional(roots_file)?;
		let mut document: DocumentMut = before.as_deref().unwrap_or_default().parse()?;
		if document.contains_key(name) {
			return Err(format!("another root is already named {}", name).into());
		}
		let mut table = toml_edit::Table::new();
		table["id"] = toml_edit::value(id);
		document[name] = toml_edit::Item::Table(table);

		let found: Vec<_> = keys.iter().map(|key| (key.clone(), name.to_string())).collect();
		let (mut changes, recorded) = self.location_changes(&found, is_contents.then_some(name))?;
		changes.push(Change { path: roots_file.to_string(), before, after: document.to_string() });
		self.commit(&Action::on_root("roots add", name), &changes)?;
		Ok(recorded.len())
	}

	pub fn retire_root(&self, name: &str) -> Result<(), Box<dyn std::error::Error>> {
		let _lock = self.lock()?;
		let roots = self.roots()?;
		let root = roots.get(name).ok_or_else(|| format!("no root is named {}", name))?;
		if let Some(date) = root.retired {
			return Err(format!("{} was already retired on {}", name, date).into());
		}
		let mut primaries = 0;
		for key in self.keys()? {
			if self.load(&key)?.primary.as_deref() == Some(name) {
				primaries += 1;
			}
		}
		if primaries > 0 {
			return Err(format!(
				"{} holds the primary of {} key{}, so it can't be retired",
				name, primaries, if primaries == 1 { "" } else { "s" },
			).into());
		}

		let before = self.read_optional(roots_file)?;
		let mut document: DocumentMut = before.as_deref().unwrap_or_default().parse()?;
		let today: Datetime = jiff::Zoned::now().date().to_string().parse()?;
		document[name]["retired"] = toml_edit::value(today);
		self.commit(&Action::on_root("roots retire", name), &[
			Change { path: roots_file.to_string(), before, after: document.to_string() },
		])
	}

	// records each key as being on the root it was found on, unless that is known
	pub fn record_found(
		&self,
		command: &'static str,
		found: &[(String, String)],
		contents_root: Option<&str>,
	) -> Result<Vec<(String, String, Role)>, Box<dyn std::error::Error>> {
		let _lock = self.lock()?;
		let (changes, recorded) = self.location_changes(found, contents_root)?;
		if recorded.is_empty() {
			return Ok(recorded);
		}
		let summary = format!(
			"record {} location{}", recorded.len(), if recorded.len() == 1 { "" } else { "s" },
		);
		self.commit(&Action { command, summary, key: None, root: None }, &changes)?;
		Ok(recorded)
	}

	fn location_changes(
		&self,
		found: &[(String, String)],
		contents_root: Option<&str>,
	) -> Result<(Vec<Change>, Vec<(String, String, Role)>), Box<dyn std::error::Error>> {
		let mut names_by_key: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
		for (key, name) in found {
			names_by_key.entry(key).or_default().push(name);
		}
		let mut changes = Vec::new();
		let mut recorded = Vec::new();
		for (key, mut names) in names_by_key {
			let Some(before) = self.read_optional(&key_file(key))? else {
				continue;
			};
			let Ok(meta) = DirMeta::parse(&before) else {
				continue;
			};
			names.retain(|name| !meta.locations().any(|known| known == *name));
			if names.is_empty() {
				continue;
			}
			let mut after = before.clone();
			for name in names {
				let role = if meta.primary.is_none() && contents_root == Some(name) {
					after = with_primary(&after, name)?;
					Role::Primary
				} else {
					after = with_replica(&after, name)?;
					Role::Replica
				};
				recorded.push((key.to_string(), name.to_string(), role));
			}
			changes.push(Change { path: key_file(key), before: Some(before), after });
		}
		Ok((changes, recorded))
	}

	pub fn reserved_keys(&self) -> Result<HashSet<String>, Box<dyn std::error::Error>> {
		Ok(self.read_optional(reserved_log)?.unwrap_or_default().lines().filter_map(reserved_key).collect())
	}

	// returns the keys that were newly reserved
	pub fn reserve(&self, keys: &[String]) -> Result<Vec<String>, Box<dyn std::error::Error>> {
		let _lock = self.lock()?;
		let already_reserved = self.reserved_keys()?;
		let fresh: Vec<String> = keys.iter()
			.filter(|key| !already_reserved.contains(*key) && !self.contains(key))
			.cloned()
			.collect();
		if fresh.is_empty() {
			return Ok(fresh);
		}

		let now = Timestamp::from_second(Timestamp::now().as_second())?;
		let before = self.read_optional(reserved_log)?;
		let mut after = before.clone().unwrap_or_default();
		for key in &fresh {
			after.push_str(&format!("{} reserve {}\n", now, key));
		}
		let summary = format!("reserve {} key{}", fresh.len(), if fresh.len() == 1 { "" } else { "s" });
		self.commit(
			&Action { command: "reserve", summary, key: None, root: None },
			&[Change { path: reserved_log.to_string(), before, after }],
		)?;
		Ok(fresh)
	}

	fn read_optional(&self, path: &str) -> Result<Option<String>, Box<dyn std::error::Error>> {
		match std::fs::read_to_string(self.path.join(path)) {
			Ok(text) => Ok(Some(text)),
			Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
			Err(error) => Err(error.into()),
		}
	}

	fn uncommitted_among(&self, paths: &[&str]) -> Result<Vec<String>, Box<dyn std::error::Error>> {
		let args = [&["status", "--porcelain", "--untracked-files=all", "--"], paths].concat();
		Ok(git::read(&self.path, &args)?.lines().map(str::to_string).collect())
	}

	pub fn uncommitted(&self) -> Result<Vec<String>, Box<dyn std::error::Error>> {
		self.uncommitted_among(&[])
	}

	// a commit made now would go astray, or end whatever is under way
	pub fn obstacle(&self) -> Option<String> {
		let operation = operations_under_way.iter()
			.find(|(file, _)| self.path.join(".git").join(file).exists());
		if let Some((_, name)) = operation {
			return Some(format!("has a {} under way; finish or abort it first", name));
		}
		if git::read(&self.path, &["symbolic-ref", "-q", "HEAD"]).is_err() {
			return Some("isn't on a branch; `git switch` back to one first".to_string());
		}
		None
	}

	pub fn require_ready(&self) -> Result<(), Box<dyn std::error::Error>> {
		match self.obstacle() {
			Some(obstacle) => Err(format!(
				"the registry at {} {}", self.path.display(), obstacle,
			).into()),
			None => Ok(()),
		}
	}

	fn require_committed(&self, paths: &[&str]) -> Result<(), Box<dyn std::error::Error>> {
		let uncommitted = self.uncommitted_among(paths)?;
		if !uncommitted.is_empty() {
			return Err(format!(
				"the registry at {} has uncommitted changes that this would be mixed up with; commit or discard them first:\n  {}",
				self.path.display(), uncommitted.join("\n  "),
			).into());
		}
		Ok(())
	}

	pub fn require_editable(&self, key: &str) -> Result<(), Box<dyn std::error::Error>> {
		self.require_ready()?;
		self.require_committed(&[&key_file(key)])
	}

	pub fn lock(&self) -> Result<File, Box<dyn std::error::Error>> {
		let file = File::options()
			.create(true)
			.append(true)
			.open(self.path.join(".git").join("sf.lock"))?;
		match file.try_lock() {
			Ok(()) => {}
			Err(TryLockError::WouldBlock) => {
				eprintln!("waiting for another sf to finish writing to the registry");
				file.lock()?;
			}
			Err(TryLockError::Error(error)) => return Err(error.into()),
		}
		Ok(file)
	}

	fn commit(
		&self,
		action: &Action,
		changes: &[Change],
	) -> Result<(), Box<dyn std::error::Error>> {
		self.require_ready()?;
		self.require_committed(&paths_of(changes))?;
		let _held = interrupt::hold();
		let Err(error) = self.write_and_record(action, changes) else {
			return Ok(());
		};
		let failures = self.undo(changes);
		if failures.is_empty() {
			return Err(error);
		}
		Err(format!("{}; and could not undo everything: {}", error, failures.join("; ")).into())
	}

	fn write_and_record(
		&self,
		action: &Action,
		changes: &[Change],
	) -> Result<(), Box<dyn std::error::Error>> {
		for change in changes {
			let path = self.path.join(&change.path);
			if let Some(parent) = path.parent() {
				std::fs::create_dir_all(parent)
					.map_err(|error| format!("{}: {}", parent.display(), error))?;
			}
			std::fs::write(&path, &change.after)
				.map_err(|error| format!("{}: {}", path.display(), error))?;
		}
		let paths = paths_of(changes);

		// forced, since a global gitignore may well cover *.log
		git::run(&self.path, &[&["add", "--force", "--"], paths.as_slice()].concat())?;
		if !self.is_staged(&paths)? {
			return Ok(());
		}
		let options = ["commit", "-q", "-m", &action.summary, "-m", &action.trailers(), "--"];
		git::run(&self.path, &[&options, paths.as_slice()].concat())
	}

	// carries on past a failure, and returns every one of them
	fn undo(&self, changes: &[Change]) -> Vec<String> {
		let mut failures = Vec::new();
		for change in changes {
			let path = self.path.join(&change.path);
			let restored = match &change.before {
				Some(before) => std::fs::write(path, before),
				None if path.exists() => std::fs::remove_file(path),
				None => Ok(()),
			};
			if let Err(error) = restored {
				failures.push(format!("{}: {}", change.path, error));
			}
		}
		if let Err(error) = self.unstage(&paths_of(changes)) {
			failures.push(error.to_string());
		}
		failures
	}

	fn is_staged(&self, paths: &[&str]) -> Result<bool, Box<dyn std::error::Error>> {
		let args = [&["diff", "--cached", "--name-only", "--"], paths].concat();
		Ok(!git::read(&self.path, &args)?.is_empty())
	}

	fn unstage(&self, paths: &[&str]) -> Result<(), Box<dyn std::error::Error>> {
		if !self.is_staged(paths)? {
			return Ok(());
		}
		git::run(&self.path, &[&["reset", "-q", "--"], paths].concat())
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn reservations_are_read_from_their_lines() {
		assert_eq!(
			reserved_key("2026-12-24T16:30:00Z reserve a3f1c2").as_deref(),
			Some("a3f1c2"),
		);
		assert_eq!(reserved_key("2026-12-24T16:30:00Z other a3f1c2"), None);
		assert_eq!(reserved_key("2026-12-24T16:30:00Z reserve nonsense"), None);
		assert_eq!(reserved_key(""), None);
	}
}
