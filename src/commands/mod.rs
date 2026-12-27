pub mod fields;
pub mod init;
pub mod new;
pub mod info;
pub mod search;
pub mod sync;
pub mod coaccess;
pub mod import;
pub mod reserve;
pub mod roots;
pub mod clone;
pub mod edit;
pub mod audit;
pub mod push;
pub mod validate;

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::config::AppConfig;
use crate::db::Database;
use crate::registry::Registry;
use crate::roots::Locator;

// for commands that need most of it; the rest take only what they use
#[derive(Clone, Copy)]
pub struct Context<'a> {
	pub registry: &'a Registry,
	pub db: &'a Database,
	pub locator: &'a Locator<'a>,
	pub config: &'a AppConfig,
}

fn report_unfinished(registry: &Registry) -> Result<(), Box<dyn std::error::Error>> {
	if let Some(obstacle) = registry.obstacle() {
		eprintln!("  the registry {}\n", obstacle);
	}
	let uncommitted = registry.uncommitted()?;
	if !uncommitted.is_empty() {
		eprintln!("  the registry has uncommitted changes:");
		for change in &uncommitted {
			eprintln!("    {}", change);
		}
		eprintln!();
	}
	Ok(())
}

fn select_roots(
	locator: &Locator,
	name: Option<&str>,
) -> Result<BTreeMap<String, PathBuf>, Box<dyn std::error::Error>> {
	let Some(name) = name else {
		return Ok(locator.connected().iter()
			.filter(|(name, _)| locator.roots[*name].retired.is_none())
			.map(|(name, path)| (name.clone(), path.clone()))
			.collect());
	};
	let root = locator.roots.get(name).ok_or_else(|| format!("no root is named {}", name))?;
	if root.retired.is_some() {
		return Err(format!("{} is retired", name).into());
	}
	let path = locator.connected().get(name)
		.ok_or_else(|| format!("{} is not connected", name))?;
	Ok(BTreeMap::from([(name.to_string(), path.clone())]))
}

fn print_section(title: &str, lines: &[String]) {
	if lines.is_empty() {
		return;
	}
	eprintln!("  {}:", title);
	for line in lines {
		eprintln!("    {}", line);
	}
	eprintln!();
}
