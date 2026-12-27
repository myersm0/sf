use std::path::Path;

use sha2::{Digest, Sha256};

use crate::confine::{resolve_file, Resolved};
use crate::meta::DirMeta;

fn read_document(dir: &Path, name: &Path) -> Option<String> {
	match resolve_file(dir, name) {
		Resolved::Inside(path) => std::fs::read_to_string(path).ok(),
		Resolved::Outside => {
			eprintln!("  (not reading {}: it resolves outside {})", name.display(), dir.display());
			None
		}
		Resolved::Absent => None,
	}
}

pub fn read_readme(dir: &Path) -> Option<String> {
	std::fs::read_dir(dir).ok()?
		.flatten()
		.map(|entry| entry.file_name())
		.filter(|name| {
			let lower = name.to_string_lossy().to_lowercase();
			lower == "readme.md" || lower == "readme" || lower == "readme.txt"
		})
		.find_map(|name| read_document(dir, Path::new(&name)))
}

pub struct GatheredContent {
	pub text: String,
	pub has_docs: bool,
}

pub fn gather_text(dir: &Path, meta: &DirMeta) -> GatheredContent {
	let mut parts = vec![meta.purpose.clone()];
	let mut has_docs = false;

	if meta.index.is_empty() {
		if let Some(contents) = read_readme(dir) {
			parts.push(contents);
			has_docs = true;
		}
	} else {
		for filename in &meta.index {
			if let Some(contents) = read_document(dir, Path::new(filename)) {
				parts.push(contents);
				has_docs = true;
			}
		}
	}

	GatheredContent {
		text: parts.join("\n\n"),
		has_docs,
	}
}

pub fn compute_content_hash(text: &str) -> String {
	let mut hasher = Sha256::new();
	hasher.update(text.as_bytes());
	format!("{:x}", hasher.finalize())
}
