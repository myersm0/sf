use clap::ValueEnum;
use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use toml::value::Datetime;

#[allow(non_upper_case_globals)]
pub const current_schema: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Status {
	Active,
	Done,
	Abandoned,
}

impl Status {
	pub fn label(self) -> &'static str {
		match self {
			Self::Active => "active",
			Self::Done => "done",
			Self::Abandoned => "abandoned",
		}
	}

	pub fn is_label(text: &str) -> bool {
		Self::value_variants().iter().any(|status| status.label() == text)
	}
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirMeta {
	pub schema: u32,
	pub purpose: String,
	#[serde(default)]
	pub tags: Vec<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub status: Option<String>,
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub index: Vec<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub primary: Option<String>,
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub replicas: Vec<String>,
	pub created: Created,
	#[serde(flatten)]
	pub extra: toml::Table,
}

// a top-level field written below the [created] header parses as part of it,
// so unknown fields are refused here though DirMeta preserves them
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Created {
	pub at: Datetime,
	pub by: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub from: Option<String>,
}

impl DirMeta {
	pub fn new(
		purpose: String,
		by: String,
		tags: Vec<String>,
	) -> Result<Self, Box<dyn std::error::Error>> {
		let now = jiff::Zoned::now().strftime("%Y-%m-%dT%H:%M:%S%:z").to_string();
		Ok(Self {
			schema: current_schema,
			purpose,
			tags,
			status: None,
			index: Vec::new(),
			primary: None,
			replicas: Vec::new(),
			created: Created { at: now.parse()?, by, from: None },
			extra: toml::Table::new(),
		})
	}

	pub fn parse(text: &str) -> Result<Self, Box<dyn std::error::Error>> {
		Ok(toml::from_str(text)?)
	}

	pub fn locations(&self) -> impl Iterator<Item = &str> {
		self.primary.iter().chain(&self.replicas).map(String::as_str)
	}
}

pub fn with_primary(text: &str, root: &str) -> Result<String, Box<dyn std::error::Error>> {
	let mut document: toml_edit::DocumentMut = text.parse()?;
	document["primary"] = toml_edit::value(root);
	Ok(document.to_string())
}

pub fn with_replica(text: &str, root: &str) -> Result<String, Box<dyn std::error::Error>> {
	let mut document: toml_edit::DocumentMut = text.parse()?;
	document.entry("replicas")
		.or_insert(toml_edit::value(toml_edit::Array::new()))
		.as_array_mut()
		.ok_or("replicas is not an array")?
		.push(root);
	Ok(document.to_string())
}

// a date without an offset is taken as local time
pub fn instant(text: &str) -> Option<Timestamp> {
	if let Ok(timestamp) = text.parse::<Timestamp>() {
		return Some(timestamp);
	}
	let local = text.parse::<DateTime>().ok()?;
	Some(local.to_zoned(TimeZone::system()).ok()?.timestamp())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[allow(non_upper_case_globals)]
	const annotated: &str = r#"# kept for the record
schema = 1
purpose = "sf project"  # terse
tags = ["x"]
class = "A"
reviewed = 2026-05-01

[created]
at = 2026-03-06T09:35:49-05:00
by = "m"

# a table of my own
[funding]
grant = "none"
"#;

	#[test]
	fn unknown_fields_are_kept_and_typed() {
		let meta = DirMeta::parse(annotated).unwrap();
		assert_eq!(meta.extra["class"].as_str(), Some("A"));
		assert!(meta.extra["reviewed"].is_datetime());
		assert_eq!(meta.extra["funding"]["grant"].as_str(), Some("none"));
	}

	#[test]
	fn recording_locations_touches_nothing_else() {
		let text = with_primary(annotated, "mac").unwrap();
		let text = with_replica(&text, "samsung-a").unwrap();
		let text = with_replica(&text, "seagate").unwrap();
		let meta = DirMeta::parse(&text).unwrap();
		assert_eq!(meta.locations().collect::<Vec<_>>(), ["mac", "samsung-a", "seagate"]);

		let added = "primary = \"mac\"\nreplicas = [\"samsung-a\", \"seagate\"]\n";
		assert_eq!(text.replace(added, ""), annotated);
	}

	#[test]
	fn a_field_stranded_below_a_table_header_is_refused() {
		let text = "schema = 1\npurpose = \"p\"\n[created]\nat = 2026-03-06\nby = \"m\"\nstatus = \"done\"\n";
		let error = DirMeta::parse(text).unwrap_err().to_string();
		assert!(error.contains("unknown field `status`"), "{}", error);
	}

	#[test]
	fn new_metadata_survives_a_round_trip() {
		let meta = DirMeta::new("p \"quoted\"".into(), "m".into(), vec!["x".into()]).unwrap();
		let parsed = DirMeta::parse(&toml::to_string(&meta).unwrap()).unwrap();
		assert_eq!(parsed.purpose, meta.purpose);
		assert_eq!(parsed.created.at, meta.created.at);
		assert!(parsed.created.at.offset.is_some());
		assert!(parsed.extra.is_empty());
	}

	#[test]
	fn instants_compare_across_offsets() {
		let east = instant("2026-03-06T01:00:00+09:00").unwrap();
		let west = instant("2026-03-05T12:00:00-05:00").unwrap();
		assert!(east < west);
		assert!(instant("2026-03-06").is_some());
		assert!(instant("March 2026").is_none());
	}
}
