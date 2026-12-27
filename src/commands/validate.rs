use std::path::Path;

use crate::commands::report_unfinished;
use crate::marker;
use crate::meta::validate::{check, check_in_directory, check_roots, Finding, Severity};
use crate::registry::Registry;
use crate::roots::Locator;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
	Sound,
	Faulty,
	Incomplete,
}

impl Verdict {
	pub fn exit_code(self) -> i32 {
		match self {
			Self::Sound => 0,
			Self::Faulty => 1,
			Self::Incomplete => 3,
		}
	}
}

struct Examined {
	label: String,
	findings: Vec<Finding>,
	is_complete: bool,
}

fn check_marker(dir: &Path, key: &str) -> Option<Finding> {
	match marker::read_key(dir) {
		Ok(Some(found)) if found == key => None,
		Ok(Some(found)) => Some(Finding::error(format!(
			"{} is marked as {}", dir.display(), found,
		))),
		Ok(None) => Some(Finding::warning(format!(
			"{} has no marker; `sf import {}` restores it", dir.display(), key,
		))),
		Err(error) => Some(Finding::error(error.to_string())),
	}
}

fn examine_key(
	registry: &Registry,
	locator: &Locator,
	key: &str,
) -> Result<Examined, Box<dyn std::error::Error>> {
	let dir = locator.find_key(key);
	let mut findings = match (registry.load(key), &dir) {
		(Err(error), _) => vec![Finding::error(error.to_string())],
		(Ok(meta), None) => check(&meta),
		(Ok(meta), Some(dir)) => {
			let mut findings = check_in_directory(&meta, dir);
			findings.extend(check_marker(dir, key));
			findings
		}
	};
	if let Ok(meta) = registry.load(key) {
		findings.extend(check_roots(&meta, &locator.roots));
	}
	Ok(Examined { label: key.to_string(), findings, is_complete: dir.is_some() })
}

pub fn run(
	registry: &Registry,
	locator: &Locator,
	key: Option<String>,
) -> Result<Verdict, Box<dyn std::error::Error>> {
	let keys = match key {
		Some(key) if registry.contains(&key) => vec![key],
		Some(key) => return Err(format!("key not found: {}", key).into()),
		None => registry.keys()?,
	};
	report_unfinished(registry)?;
	let examined = keys.iter()
		.map(|key| examine_key(registry, locator, key))
		.collect::<Result<Vec<_>, _>>()?;

	for Examined { label, findings, is_complete } in &examined {
		if findings.is_empty() && *is_complete {
			continue;
		}
		eprintln!("  {}", label);
		for finding in findings {
			eprintln!("    {}: {}", finding.severity.label(), finding.message);
		}
		if !is_complete {
			eprintln!("    no accessible location, so only its metadata was checked");
		}
		eprintln!();
	}

	let count = |severity: Severity| {
		examined.iter()
			.flat_map(|examined| &examined.findings)
			.filter(|finding| finding.severity == severity)
			.count()
	};
	let errors = count(Severity::Error);
	let warnings = count(Severity::Warning);
	let incomplete = examined.iter().filter(|examined| !examined.is_complete).count();
	eprintln!(
		"validate: {} checked, {} of them incompletely, {} error{}, {} warning{}",
		examined.len(),
		incomplete,
		errors,
		if errors == 1 { "" } else { "s" },
		warnings,
		if warnings == 1 { "" } else { "s" },
	);

	Ok(if errors > 0 {
		Verdict::Faulty
	} else if incomplete > 0 {
		Verdict::Incomplete
	} else {
		Verdict::Sound
	})
}
