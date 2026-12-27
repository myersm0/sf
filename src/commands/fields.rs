use clap::Args;

use crate::config::AppConfig;
use crate::meta::{validate, DirMeta, Status};
use crate::prompt;

#[derive(Args)]
pub struct Fields {
	/// What the directory is for
	#[arg(long)]
	purpose: Option<String>,
	/// Who created it (defaults to created_by in the config, then $USER)
	#[arg(long, alias = "author")]
	by: Option<String>,
	#[arg(long, value_delimiter = ',')]
	tags: Option<Vec<String>>,
	#[arg(long)]
	status: Option<Status>,
}

pub fn require(
	flag: &str,
	label: &str,
	suggestion: Option<&str>,
) -> Result<String, Box<dyn std::error::Error>> {
	if !prompt::is_interactive() {
		return Err(format!(
			"--{} is required, since stdin is not a terminal to prompt on", flag,
		).into());
	}
	let answer = match suggestion {
		Some(suggestion) => prompt::ask_with_default(label, suggestion)?,
		None => prompt::ask(label)?,
	};
	if answer.is_empty() {
		return Err(format!("{} is required", label).into());
	}
	Ok(answer)
}

fn ask_for_tags() -> Result<Vec<String>, Box<dyn std::error::Error>> {
	if !prompt::is_interactive() {
		return Ok(Vec::new());
	}
	let answer = prompt::ask("tags (comma-separated)")?;
	Ok(answer.split(',').map(str::to_string).collect())
}

impl Fields {
	pub fn compose(
		self,
		config: &AppConfig,
		suggested_purpose: Option<&str>,
	) -> Result<DirMeta, Box<dyn std::error::Error>> {
		let purpose = match self.purpose {
			Some(purpose) => purpose,
			None => require("purpose", "purpose", suggested_purpose)?,
		};
		let by = match self.by.or_else(|| config.resolve_creator()) {
			Some(by) => by,
			None => require("by", "created by", None)?,
		};
		let tags = match self.tags {
			Some(tags) => tags,
			None => ask_for_tags()?,
		};
		let tags = tags.iter()
			.map(|tag| tag.trim().to_string())
			.filter(|tag| !tag.is_empty())
			.collect();

		let mut meta = DirMeta::new(purpose, by, tags)?;
		meta.status = self.status.map(|status| status.label().to_string());
		validate::require_sound(&validate::check(&meta))?;
		Ok(meta)
	}
}
