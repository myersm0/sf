use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq)]
pub enum Resolved {
	Inside(PathBuf),
	Outside,
	Absent,
}

pub fn resolve_file(dir: &Path, name: &Path) -> Resolved {
	let Ok(dir) = std::fs::canonicalize(dir) else {
		return Resolved::Absent;
	};
	let Ok(path) = std::fs::canonicalize(dir.join(name)) else {
		return Resolved::Absent;
	};
	if !path.starts_with(&dir) {
		return Resolved::Outside;
	}
	if !path.is_file() {
		return Resolved::Absent;
	}
	Resolved::Inside(path)
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::os::unix::fs::symlink;

	fn temp_dir(name: &str) -> PathBuf {
		let path = std::env::temp_dir()
			.join(format!("sf_confine_{}_{}", std::process::id(), name));
		std::fs::create_dir_all(path.join("key/docs")).unwrap();
		std::fs::create_dir_all(path.join("key-sibling")).unwrap();
		std::fs::write(path.join("key/docs/notes.md"), "x").unwrap();
		std::fs::write(path.join("key-sibling/secret.md"), "x").unwrap();
		std::fs::canonicalize(path).unwrap()
	}

	fn resolve(base: &Path, name: &str) -> Resolved {
		resolve_file(&base.join("key"), Path::new(name))
	}

	#[test]
	fn paths_that_stay_inside_are_resolved() {
		let base = temp_dir("inside");
		symlink("docs/notes.md", base.join("key/README.md")).unwrap();
		let notes = Resolved::Inside(base.join("key/docs/notes.md"));
		assert_eq!(resolve(&base, "docs/notes.md"), notes);
		assert_eq!(resolve(&base, "docs/../docs/notes.md"), notes);
		assert_eq!(resolve(&base, "README.md"), notes);
		std::fs::remove_dir_all(&base).unwrap();
	}

	#[test]
	fn dot_dot_absolute_paths_and_symlinks_cannot_leave() {
		let base = temp_dir("outside");
		let secret = base.join("key-sibling/secret.md");
		symlink(&secret, base.join("key/README.md")).unwrap();
		symlink(base.join("key-sibling"), base.join("key/linked")).unwrap();
		assert_eq!(resolve(&base, "../key-sibling/secret.md"), Resolved::Outside);
		assert_eq!(resolve(&base, secret.to_str().unwrap()), Resolved::Outside);
		assert_eq!(resolve(&base, "README.md"), Resolved::Outside);
		assert_eq!(resolve(&base, "linked/secret.md"), Resolved::Outside);
		std::fs::remove_dir_all(&base).unwrap();
	}

	#[test]
	fn only_regular_files_count_as_present() {
		let base = temp_dir("absent");
		assert_eq!(resolve(&base, "docs"), Resolved::Absent);
		assert_eq!(resolve(&base, "missing.md"), Resolved::Absent);
		std::fs::remove_dir_all(&base).unwrap();
	}

	#[test]
	fn a_symlinked_key_directory_is_not_itself_an_escape() {
		let base = temp_dir("linked_key");
		symlink(base.join("key"), base.join("alias")).unwrap();
		assert_eq!(
			resolve_file(&base.join("alias"), Path::new("docs/notes.md")),
			Resolved::Inside(base.join("key/docs/notes.md")),
		);
		std::fs::remove_dir_all(&base).unwrap();
	}
}
