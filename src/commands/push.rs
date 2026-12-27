use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::backup;
use crate::commands::{print_section, select_roots, Context};
use crate::config::AppConfig;
use crate::marker;
use crate::roots;

// from the cache directory tagging specification, https://bford.info/cachedir/
#[allow(non_upper_case_globals)]
const cache_signature: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";

fn is_tagged_as_cache(dir: &Path) -> bool {
	let mut start = [0; cache_signature.len()];
	File::open(dir.join("CACHEDIR.TAG"))
		.and_then(|mut file| file.read_exact(&mut start))
		.is_ok_and(|()| start == cache_signature)
}

struct Primary {
	key: String,
	purpose: String,
	path: PathBuf,
}

struct Target {
	name: String,
	path: PathBuf,
}

// None if the root that holds it isn't connected
fn find_primary(
	context: Context,
	key: &str,
) -> Result<Option<Primary>, Box<dyn std::error::Error>> {
	let Context { registry, locator, .. } = context;
	let meta = registry.load(key)?;
	let name = meta.primary.ok_or_else(|| format!("{} has no primary recorded", key))?;
	if !locator.roots.contains_key(&name) {
		return Err(format!("{} names an unknown root, {}", key, name).into());
	}
	let Some(root) = locator.connected().get(&name) else {
		return Ok(None);
	};
	let path = root.join(key);
	if !path.is_dir() {
		return Err(format!("{} is not on {}", key, name).into());
	}
	if !marker::is_for(&path, key) {
		return Err(format!(
			"{} isn't marked as {}; if it is the right directory and only the marker was lost, `sf import {}` restores it",
			path.display(), key, path.display(),
		).into());
	}
	if is_tagged_as_cache(&path) {
		return Err(format!(
			"{} is tagged as a cache, so a backup could leave out everything in it; remove {} if it isn't one",
			path.display(), path.join("CACHEDIR.TAG").display(),
		).into());
	}
	Ok(Some(Primary { key: key.to_string(), purpose: meta.purpose, path }))
}

struct Run<'a> {
	context: Context<'a>,
	command: &'a str,
	targets: Vec<Target>,
	total: usize,
	reached: usize,
	backed_up: usize,
	recorded: usize,
	failures: Vec<String>,
}

impl Run<'_> {
	// a drive can be pulled out halfway, leaving an ordinary folder in its place
	fn drop_disconnected_targets(&mut self) {
		let locator = self.context.locator;
		let is_connected = |target: &Target| {
			roots::read_id(&target.path)
				.is_ok_and(|id| id.as_ref() == Some(&locator.roots[&target.name].id))
		};
		let (connected, gone) = std::mem::take(&mut self.targets).into_iter()
			.partition(is_connected);
		self.targets = connected;
		self.failures.extend(gone.iter()
			.map(|target: &Target| format!("{} was disconnected", target.name)));
	}

	// a failure is noted, and doesn't keep the others from being backed up
	fn back_up(&mut self, primaries: &[Primary]) {
		let mut found = Vec::new();
		for primary in primaries {
			self.reached += 1;
			self.drop_disconnected_targets();
			for target in &self.targets {
				if primary.path.parent() == Some(target.path.as_path()) {
					eprintln!("\n  {} has its primary on {}, so not there", primary.key, target.name);
					continue;
				}
				eprintln!(
					"\n  {} to {} ({} of {}): {}",
					primary.key, target.name, self.reached, self.total, primary.purpose,
				);
				match backup::push(self.command, &primary.key, &primary.path, &target.path) {
					Ok(()) => found.push((primary.key.clone(), target.name.clone())),
					Err(reason) => self.failures
						.push(format!("{} to {}: {}", primary.key, target.name, reason)),
				}
			}
		}
		self.backed_up += found.len();
		match self.context.registry.record_found("push", &found, None) {
			Ok(recorded) => self.recorded += recorded.len(),
			Err(error) => self.failures
				.push(format!("could not record the new replicas: {}", error)),
		}
	}
}

fn find_targets(
	context: Context,
	name: Option<&str>,
) -> Result<Vec<Target>, Box<dyn std::error::Error>> {
	let targets: Vec<Target> = select_roots(context.locator, name)?.into_iter()
		.filter(|(_, path)| *path != context.locator.contents_path)
		.map(|(name, path)| Target { name, path })
		.collect();
	if targets.is_empty() {
		return Err(match name {
			Some(name) => format!("{} is the contents root; backups go to the other roots", name),
			None => "no root to back up to is connected".to_string(),
		}.into());
	}
	Ok(targets)
}

pub fn run(
	context: Context,
	named: Option<&str>,
	root: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
	let Context { registry, config, .. } = context;
	let started = Instant::now();
	let Some(command) = config.backup.push.as_deref() else {
		return Err(format!(
			"no backup command is set; add `push` under `[backup]` in {}",
			AppConfig::path()?.display(),
		).into());
	};
	registry.require_ready()?;
	context.locator.require_name_at(&context.locator.contents_path)?;
	let mut targets = find_targets(context, root)?;

	let mut keys = match named {
		Some(key) => vec![key.to_string()],
		None => registry.keys()?,
	};
	let mut primaries = Vec::new();
	let mut out_of_reach = Vec::new();
	let mut failures = Vec::new();
	keys.retain(|key| Some(key) != config.registry.as_ref());
	keys.extend(config.registry.clone());
	for key in keys {
		let is_named = named == Some(key.as_str());
		match find_primary(context, &key) {
			Ok(Some(primary)) => primaries.push(primary),
			Ok(None) if is_named => {
				return Err(format!("the root that holds the primary of {} is not connected", key).into());
			}
			Ok(None) => out_of_reach.push(key),
			Err(error) if is_named => return Err(error),
			Err(error) => failures.push(error.to_string()),
		}
	}

	if let Some(list) = &config.backup.list {
		targets.retain(|target| {
			backup::list(list, &target.path)
				.inspect_err(|reason| failures.push(format!(
					"{} was skipped, since its backups could not be listed: {}", target.name, reason,
				)))
				.is_ok()
		});
	}

	let total = primaries.len();
	// the registry goes last, so that its backup has the replicas recorded just before
	let (own, others): (Vec<_>, Vec<_>) = primaries.into_iter()
		.partition(|primary| Some(&primary.key) == config.registry.as_ref());
	let mut run = Run {
		context, command, targets, total, reached: 0, backed_up: 0, recorded: 0, failures,
	};
	run.back_up(&others);
	run.back_up(&own);

	eprintln!();
	print_section("primary not connected", &out_of_reach);
	print_section("failed", &run.failures);
	let seconds = started.elapsed().as_secs();
	eprintln!(
		"push: {} backup{} made in {}:{:02}:{:02}, {} newly recorded, {} out of reach, {} failed",
		run.backed_up,
		if run.backed_up == 1 { "" } else { "s" },
		seconds / 3600,
		seconds / 60 % 60,
		seconds % 60,
		run.recorded,
		out_of_reach.len(),
		run.failures.len(),
	);
	if !run.failures.is_empty() {
		return Err("not everything was backed up".into());
	}
	if run.backed_up == 0 {
		return Err("nothing was backed up".into());
	}
	Ok(())
}
