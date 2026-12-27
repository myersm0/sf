use std::collections::HashSet;
use std::path::Path;

use rand::Rng;

use crate::registry::Registry;

#[allow(non_upper_case_globals)]
pub const key_length: usize = 6;

pub fn is_valid(name: &str) -> bool {
	name.len() == key_length
		&& name.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub fn normalize(name: &str) -> Option<String> {
	Some(name.to_ascii_lowercase()).filter(|key| is_valid(key))
}

pub fn parse(text: &str) -> Result<String, String> {
	normalize(text).ok_or_else(|| format!("a key is {} hex digits", key_length))
}

pub fn generate() -> String {
	let ceiling = 16u32.pow(key_length as u32);
	let value: u32 = rand::thread_rng().gen_range(0..ceiling);
	format!("{:0width$x}", value, width = key_length)
}

fn is_taken(registry: &Registry, reserved_keys: &HashSet<String>, root: &Path, key: &str) -> bool {
	registry.contains(key) || reserved_keys.contains(key) || root.join(key).exists()
}

pub fn generate_unique(registry: &Registry, root: &Path) -> Result<String, Box<dyn std::error::Error>> {
	let reserved_keys = registry.reserved_keys()?;
	std::iter::repeat_with(generate)
		.take(100)
		.find(|key| !is_taken(registry, &reserved_keys, root, key))
		.ok_or_else(|| "failed to generate a unique key after 100 attempts".into())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn well_formed_keys_are_accepted() {
		assert!(is_valid("a3f1c2"));
		assert!(is_valid("000000"));
		assert!(is_valid("301018"));
	}

	#[test]
	fn english_words_can_be_well_formed_keys() {
		assert!(is_valid("decade"));
		assert!(is_valid("facade"));
		assert!(is_valid("deface"));
	}

	#[test]
	fn malformed_keys_are_rejected() {
		assert!(!is_valid("A3F1C2"));
		assert!(!is_valid("a3f1c"));
		assert!(!is_valid("a3f1c22"));
		assert!(!is_valid("a3f1g2"));
		assert!(!is_valid(""));
		assert!(!is_valid("a3f1c\u{e9}"));
	}

	#[test]
	fn letter_case_is_normalized() {
		assert_eq!(normalize("A3F1C2").as_deref(), Some("a3f1c2"));
		assert_eq!(normalize("a3f1g2"), None);
	}

	#[test]
	fn registered_reserved_and_existing_keys_are_taken() {
		let base = std::env::temp_dir().join(format!("sf_keys_{}", std::process::id()));
		for dir in [".git", "keys", "root/cccccc"] {
			std::fs::create_dir_all(base.join(dir)).unwrap();
		}
		std::fs::write(base.join("keys/aaaaaa.toml"), "").unwrap();
		std::fs::write(base.join(".sf"), "schema = 1\nkey = \"aaaaaa\"\n").unwrap();
		std::fs::write(base.join("reserved.log"), "2026-12-24T00:00:00Z reserve bbbbbb\n").unwrap();

		let registry = Registry::open(&base).unwrap();
		let reserved_keys = registry.reserved_keys().unwrap();
		let is_taken = |key| is_taken(&registry, &reserved_keys, &base.join("root"), key);
		assert!(is_taken("aaaaaa") && is_taken("bbbbbb") && is_taken("cccccc"));
		assert!(!is_taken("dddddd"));
		std::fs::remove_dir_all(&base).unwrap();
	}

	#[test]
	fn generated_keys_are_well_formed() {
		for _ in 0..1000 {
			assert!(is_valid(&generate()));
		}
	}
}
