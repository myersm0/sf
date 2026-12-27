use std::path::Path;

use super::{current_schema, DirMeta, Status};
use crate::confine::{resolve_file, Resolved};
use crate::roots::Roots;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
	Error,
	Warning,
	Note,
}

impl Severity {
	pub fn label(&self) -> &'static str {
		match self {
			Self::Error => "error",
			Self::Warning => "warning",
			Self::Note => "note",
		}
	}
}

#[derive(Debug, Clone)]
pub struct Finding {
	pub severity: Severity,
	pub message: String,
}

impl Finding {
	pub fn error(message: impl Into<String>) -> Self {
		Self { severity: Severity::Error, message: message.into() }
	}

	pub fn warning(message: impl Into<String>) -> Self {
		Self { severity: Severity::Warning, message: message.into() }
	}

	pub fn note(message: impl Into<String>) -> Self {
		Self { severity: Severity::Note, message: message.into() }
	}
}

pub fn has_errors(findings: &[Finding]) -> bool {
	findings.iter().any(|finding| finding.severity == Severity::Error)
}

pub fn require_sound(findings: &[Finding]) -> Result<(), Box<dyn std::error::Error>> {
	for finding in findings {
		eprintln!("  {}: {}", finding.severity.label(), finding.message);
	}
	if has_errors(findings) {
		return Err("metadata has errors; fix them and try again".into());
	}
	Ok(())
}

pub fn check(meta: &DirMeta) -> Vec<Finding> {
	let mut findings = Vec::new();

	if !(1..=current_schema).contains(&meta.schema) {
		findings.push(Finding::error(format!(
			"schema is {}, and this build of sf supports 1 to {}",
			meta.schema, current_schema,
		)));
	}
	let at = &meta.created.at;
	if at.date.is_none() || at.time.is_some() != at.offset.is_some() {
		findings.push(Finding::error(format!(
			"created.at is `{}`; it must be a date, or a date and time with an offset",
			at,
		)));
	}
	if meta.purpose.trim().is_empty() {
		findings.push(Finding::error("purpose is empty; it is the primary search signal"));
	}
	if meta.created.by.trim().is_empty() {
		findings.push(Finding::warning("created.by is empty"));
	}
	if let Some(status) = meta.status.as_deref().filter(|text| !Status::is_label(text)) {
		findings.push(Finding::error(format!(
			"status is `{}`, not active, done or abandoned; `search --status` would never find it",
			status,
		)));
	}
	let mut names: Vec<&str> = meta.locations().collect();
	names.sort();
	if let Some(pair) = names.windows(2).find(|pair| pair[0] == pair[1]) {
		findings.push(Finding::error(format!(
			"{} is listed more than once among primary and replicas", pair[0],
		)));
	}
	if !meta.extra.is_empty() {
		let mut names: Vec<&str> = meta.extra.keys().map(|name| name.as_str()).collect();
		names.sort();
		findings.push(Finding::note(format!(
			"fields not in the schema, preserved as written: {}",
			names.join(", "),
		)));
	}

	findings
}

pub fn check_roots(meta: &DirMeta, roots: &Roots) -> Vec<Finding> {
	meta.locations()
		.filter(|name| !roots.contains_key(*name))
		.map(|name| Finding::error(format!("no root is named `{}`", name)))
		.collect()
}

pub fn check_in_directory(meta: &DirMeta, dir: &Path) -> Vec<Finding> {
	let mut findings = check(meta);

	for filename in &meta.index {
		match resolve_file(dir, Path::new(filename)) {
			Resolved::Inside(_) => {}
			Resolved::Outside => findings.push(Finding::error(format!(
				"index lists `{}`, which resolves outside the directory",
				filename,
			))),
			Resolved::Absent => findings.push(Finding::warning(format!(
				"index lists `{}`, which is not a file in the directory",
				filename,
			))),
		}
	}

	findings
}

#[cfg(test)]
mod tests {
	use super::*;

	fn sound_meta() -> DirMeta {
		DirMeta::parse(
			"schema = 1\npurpose = \"a project\"\n[created]\nat = 2026-03-06\nby = \"m\"\n",
		).unwrap()
	}

	fn severities(findings: &[Finding]) -> Vec<Severity> {
		findings.iter().map(|finding| finding.severity).collect()
	}

	fn severities_after(change: impl FnOnce(&mut DirMeta)) -> Vec<Severity> {
		let mut meta = sound_meta();
		change(&mut meta);
		severities(&check(&meta))
	}

	fn temp_dir(name: &str) -> std::path::PathBuf {
		let path = std::env::temp_dir()
			.join(format!("sf_validate_{}_{}", std::process::id(), name));
		std::fs::create_dir_all(&path).unwrap();
		path
	}

	#[test]
	fn sound_metadata_yields_nothing() {
		assert!(check(&sound_meta()).is_empty());
	}

	#[test]
	fn created_at_is_a_date_or_a_timestamp_with_an_offset() {
		let with_at = |at: &str| severities_after(|meta| meta.created.at = at.parse().unwrap());
		assert!(with_at("2026-03-06").is_empty());
		assert!(with_at("2026-03-06T09:35:49-05:00").is_empty());
		assert!(with_at("2026-03-06T14:35:49Z").is_empty());
		assert_eq!(with_at("2026-03-06T09:35:49"), [Severity::Error]);
		assert_eq!(with_at("09:35:49"), [Severity::Error]);
	}

	#[test]
	fn only_supported_schemas_are_sound() {
		assert_eq!(severities_after(|meta| meta.schema = 0), [Severity::Error]);
		assert_eq!(severities_after(|meta| meta.schema = current_schema + 1), [Severity::Error]);
	}

	#[test]
	fn an_empty_purpose_is_an_error_and_an_empty_creator_a_warning() {
		assert_eq!(severities_after(|meta| meta.purpose = "  ".into()), [Severity::Error]);
		assert_eq!(severities_after(|meta| meta.created.by = "".into()), [Severity::Warning]);
	}

	#[test]
	fn status_must_be_a_known_word() {
		let with_status = |status: &str| severities_after(|meta| meta.status = Some(status.into()));
		assert!(with_status("done").is_empty());
		assert_eq!(with_status("Done"), [Severity::Error]);
		assert_eq!(with_status("paused"), [Severity::Error]);
	}

	#[test]
	fn a_root_is_listed_once() {
		let with_replicas = |replicas: &[&str]| severities_after(|meta| {
			meta.primary = Some("mac".into());
			meta.replicas = replicas.iter().map(|name| name.to_string()).collect();
		});
		assert!(with_replicas(&["samsung-a", "seagate"]).is_empty());
		assert_eq!(with_replicas(&["mac"]), [Severity::Error]);
		assert_eq!(with_replicas(&["seagate", "samsung-a", "seagate"]), [Severity::Error]);
	}

	#[test]
	fn fields_outside_the_schema_are_noted_not_faulted() {
		let mut meta = sound_meta();
		meta.extra.insert("reviewed".into(), true.into());
		meta.extra.insert("class".into(), "A".into());
		let findings = check(&meta);
		assert_eq!(severities(&findings), [Severity::Note]);
		assert!(findings[0].message.contains("class, reviewed"));
	}

	#[test]
	fn missing_index_files_warn() {
		let dir = temp_dir("index");
		std::fs::write(dir.join("present.md"), "x").unwrap();
		let mut meta = sound_meta();
		meta.index = vec!["present.md".into(), "absent.md".into()];
		let findings = check_in_directory(&meta, &dir);
		assert_eq!(severities(&findings), [Severity::Warning]);
		assert!(findings[0].message.contains("absent.md"));
		std::fs::remove_dir_all(&dir).unwrap();
	}

	#[test]
	fn index_entries_that_leave_the_directory_are_errors() {
		let dir = temp_dir("escaping_index");
		let mut meta = sound_meta();
		meta.index = vec!["../".repeat(12) + "etc/hosts", "/etc/hosts".into()];
		assert_eq!(
			severities(&check_in_directory(&meta, &dir)),
			[Severity::Error, Severity::Error],
		);
		std::fs::remove_dir_all(&dir).unwrap();
	}
}
