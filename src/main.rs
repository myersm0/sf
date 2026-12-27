mod backup;
mod commands;
mod config;
mod confine;
mod db;
mod embed;
mod git;
mod interrupt;
mod keys;
mod marker;
mod meta;
mod picker;
mod prompt;
mod registry;
mod roots;

use std::convert::Infallible;
use std::path::PathBuf;

use clap::error::ErrorKind;
use clap::{CommandFactory, Parser, Subcommand};
use jiff::Timestamp;
use toml::value::Datetime;

use crate::commands::fields::Fields;
use crate::commands::Context;
use crate::config::AppConfig;
use crate::db::{Database, DirectoryFilter};
use crate::meta::Status;
use crate::registry::Registry;
use crate::roots::Locator;

#[derive(Parser)]
#[command(
	name = "sf",
	version,
	about = "Flat directory manager with semantic search and backup tracking",
)]
struct Cli {
	#[command(subcommand)]
	command: Commands,
}

#[derive(Subcommand)]
enum Commands {
	/// Start a registry, as a keyed directory in contents_path
	Init {
		#[arg(long, default_value = "sf registry")]
		purpose: String,
		/// Name for the contents root in this registry
		#[arg(long, default_value = "contents", value_parser = roots::parse_name)]
		root: String,
	},
	/// Create a new directory with a random hex key
	New {
		#[command(flatten)]
		fields: Fields,
		/// Create in a specific root instead of the default contents_path
		#[arg(long)]
		path: Option<PathBuf>,
	},
	/// Display metadata for a key
	Info {
		#[arg(value_parser = keys::parse)]
		key: String,
	},
	/// List every directory, and pick one to go to
	#[command(visible_alias = "ls")]
	List,
	/// Search directories by metadata and/or semantic query
	Search {
		query: Option<String>,
		#[arg(long, value_delimiter = ',', value_parser = parse_tag)]
		tags: Option<Vec<String>>,
		/// Who created the directory
		#[arg(long, alias = "author")]
		by: Option<String>,
		/// Name the directory had before sf renamed it
		#[arg(long, alias = "source")]
		from: Option<String>,
		/// Date, or date and time; local time unless it has an offset
		#[arg(long, value_parser = parse_since)]
		since: Option<Timestamp>,
		/// Directories without a status count as active
		#[arg(long)]
		status: Option<Status>,
	},
	/// Show co-access neighbors of a key (NPMI)
	Coaccess {
		#[arg(value_parser = keys::parse)]
		key: String,
		#[arg(short, long, default_value_t = 15)]
		number: usize,
	},
	/// Back up directories to connected roots, using the command in the config
	Push {
		/// Defaults to every registered directory
		#[arg(value_parser = keys::parse)]
		key: Option<String>,
		/// Name of a single root to back up to
		#[arg(long)]
		root: Option<String>,
	},
	/// Check the copies on every connected root, and record new ones
	Audit {
		/// Name of a single root to check
		root: Option<String>,
	},
	/// Manage the places that hold keyed directories
	Roots {
		#[command(subcommand)]
		action: RootsAction,
	},
	/// Re-embed all directories
	Sync {
		/// Embed directories even if they have no docs
		#[arg(short, long)]
		force: bool,
	},
	/// Edit a directory's metadata
	Edit {
		#[arg(value_parser = keys::parse)]
		key: String,
	},
	/// Check metadata against the schema
	Validate {
		/// Defaults to every registered directory
		#[arg(value_parser = keys::parse)]
		key: Option<String>,
	},
	/// Clone a repository into the contents root and register it
	Clone {
		url: String,
		#[command(flatten)]
		fields: Fields,
	},
	/// Keep the keys of unregistered directories from being generated again
	Reserve {
		/// Root whose keyed directories to reserve, such as a backup drive
		#[arg(long, value_name = "PATH")]
		scan: PathBuf,
	},
	/// Bring an existing directory under management
	Import {
		/// Path to the directory, or its name within the root
		target: String,
		/// Root the directory lives in (defaults to contents_path)
		#[arg(long)]
		path: Option<PathBuf>,
		#[command(flatten)]
		fields: Fields,
		/// When it was created: a date, or a date and time with an offset
		#[arg(long, value_parser = parse_at)]
		at: Option<Datetime>,
		/// Rename without confirming
		#[arg(short, long)]
		force: bool,
	},
}

#[derive(Subcommand)]
enum RootsAction {
	/// Register a place that holds keyed directories, such as a backup drive
	Add {
		path: PathBuf,
		#[arg(long, value_parser = roots::parse_name)]
		name: String,
		/// Take the place of a root that isn't connected without confirming
		#[arg(short, long)]
		force: bool,
	},
	/// Show every root, and where it is connected
	List,
	/// Stop counting a root's replicas, and stop expecting it to be connected
	Retire {
		name: String,
	},
}

fn parse_tag(text: &str) -> Result<String, Infallible> {
	Ok(text.trim().to_string())
}

fn parse_since(text: &str) -> Result<Timestamp, String> {
	meta::instant(text).ok_or_else(|| "expected a date such as 2026-03-06".to_string())
}

fn parse_at(text: &str) -> Result<Datetime, String> {
	text.parse().map_err(|_| "expected a date such as 2026-03-06".to_string())
}

fn main() {
	if let Err(error) = run(Cli::parse()) {
		eprintln!("error: {}", error);
		std::process::exit(1);
	}
}

fn open_cache(
	config: &AppConfig,
	registry: &Registry,
) -> Result<Database, Box<dyn std::error::Error>> {
	let db = Database::open(&config.db_path)?;
	if !db.is_current()? {
		let _lock = registry.lock()?;
		db.initialize()?;
	}
	Ok(db)
}

fn run(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
	let config = AppConfig::load()?;
	if let Commands::Init { purpose, root } = cli.command {
		let started = commands::init::run(&config, purpose, &root)?;
		let db = open_cache(&config, &started.registry)?;
		db.upsert_directory(&started.key, &started.meta)?;
		return Ok(());
	}
	let registry = Registry::open(&config.registry_path()?)?;
	let db = open_cache(&config, &registry)?;
	let locator = Locator::new(&registry, &db, &config)?;
	let context = Context { registry: &registry, db: &db, locator: &locator, config: &config };

	match cli.command {
		Commands::Init { .. } => unreachable!("handled before the registry is opened"),
		Commands::New { fields, path } => {
			commands::new::run(context, fields, path)?;
		}
		Commands::Info { key } => {
			commands::info::run(&registry, &locator, &key)?;
		}
		Commands::List => {
			commands::search::list(context)?;
		}
		Commands::Search { query, tags, by, from, since, status } => {
			let filter = DirectoryFilter { by, from, since, status, tags };
			if query.is_none() && filter.is_empty() {
				Cli::command().error(
					ErrorKind::MissingRequiredArgument,
					"search needs a query or a filter; to see every directory, use `sf list`",
				).exit();
			}
			let client = if query.is_some() {
				Some(embed::build_client(&config)?)
			} else {
				None
			};
			commands::search::run(
				context,
				client.as_ref().map(|c| c.as_ref()),
				query,
				&filter,
			)?;
		}
		Commands::Coaccess { key, number } => {
			commands::coaccess::run(context, &key, number)?;
		}
		Commands::Push { key, root } => {
			commands::push::run(context, key.as_deref(), root.as_deref())?;
		}
		Commands::Audit { root } => {
			commands::audit::run(context, root.as_deref())?;
		}
		Commands::Roots { action: RootsAction::Add { path, name, force } } => {
			commands::roots::add(context, &path, &name, force)?;
		}
		Commands::Roots { action: RootsAction::List } => {
			commands::roots::list(&registry, &locator)?;
		}
		Commands::Roots { action: RootsAction::Retire { name } } => {
			commands::roots::retire(&registry, &name)?;
		}
		Commands::Sync { force } => {
			let client = embed::build_client(&config)?;
			commands::sync::run(context, client.as_ref(), force)?;
		}
		Commands::Edit { key } => {
			commands::edit::run(context, &key)?;
		}
		Commands::Reserve { scan } => {
			commands::reserve::run(&registry, &scan)?;
		}
		Commands::Import { target, path, fields, at, force } => {
			commands::import::run(context, &target, path, fields, at, force)?;
		}
		Commands::Clone { url, fields } => {
			commands::clone::run(context, &url, fields)?;
		}
		Commands::Validate { key } => {
			let verdict = commands::validate::run(&registry, &locator, key)?;
			std::process::exit(verdict.exit_code());
		}
	}

	Ok(())
}
