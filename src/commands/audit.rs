use std::collections::{BTreeMap, HashSet};

use jiff::Timestamp;

use crate::backup::{self, Backups};
use crate::commands::{print_section, report_unfinished, select_roots, Context};
use crate::registry::{Registry, Role};
use crate::roots;

// how current the backups on a root are, taking only registered keys into account
fn summarize(
	registry: &Registry,
	name: &str,
	backups: &Backups,
	now: Timestamp,
) -> String {
	let mut known: Vec<(&String, &Timestamp)> = backups.iter()
		.filter(|(key, _)| registry.contains(key))
		.collect();
	known.sort_by_key(|(_, time)| **time);
	let (Some((stalest, oldest)), Some((_, newest))) = (known.first(), known.last()) else {
		return format!("{}: none", name);
	};
	let unrecorded = known.iter()
		.filter(|(key, _)| {
			registry.load(key).is_ok_and(|meta| meta.locations().all(|known| known != name))
		})
		.count();
	let note = match unrecorded {
		0 => String::new(),
		_ => format!("; {} not recorded yet (`sf push` will do that)", unrecorded),
	};
	format!(
		"{}: {} backed up; newest {} ago, oldest {} ago ({}){}",
		name,
		known.len(),
		backup::describe_age(**newest, now),
		backup::describe_age(**oldest, now),
		stalest,
		note,
	)
}

pub fn run(
	context: Context,
	name: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
	let Context { registry, locator, config, .. } = context;
	let selected = select_roots(locator, name)?;
	let contents_root = locator.name_at(&locator.contents_path)?;
	if contents_root.is_none() {
		eprintln!("  {}\n", locator.explain_unknown(&locator.contents_path));
	}

	report_unfinished(registry)?;

	let mut found = Vec::new();
	let mut strays = Vec::new();
	let mut renamed = Vec::new();
	let mut unmarked = Vec::new();
	let mut unreadable = Vec::new();
	let mut others = Vec::new();
	for (name, path) in &selected {
		let scan = roots::scan(path)?;
		for key in scan.present {
			if registry.contains(&key) {
				found.push((key, name.clone()));
			} else {
				strays.push(format!("{} on {}", key, name));
			}
		}
		renamed.extend(scan.renamed.iter()
			.map(|(key, directory)| format!("{} at {}", key, path.join(directory).display())));
		let (copies, unregistered): (Vec<_>, Vec<_>) = scan.unmarked.into_iter()
			.partition(|key| registry.contains(key));
		unmarked.extend(copies.iter().map(|key| format!("{} on {}", key, name)));
		if !unregistered.is_empty() {
			others.push(format!("{} on {}", unregistered.len(), name));
		}
		unreadable.extend(scan.unreadable);
	}
	let recording = registry.record_found("audit", &found, contents_root);
	let recorded: Vec<String> = recording.iter().flatten()
		.map(|(key, name, role)| match role {
			Role::Primary => format!("{} has its primary on {}", key, name),
			Role::Replica => format!("{} has a replica on {}", key, name),
		})
		.collect();

	let mut listings: BTreeMap<&str, Backups> = BTreeMap::new();
	let mut unlisted: BTreeMap<&str, String> = BTreeMap::new();
	if let Some(command) = &config.backup.list {
		for (name, path) in selected.iter().filter(|(_, path)| **path != locator.contents_path) {
			match backup::list(command, path) {
				Ok(backups) => { listings.insert(name, backups); }
				Err(reason) => { unlisted.insert(name, reason); }
			}
		}
	}

	let marked: HashSet<(&str, &str)> = found.iter()
		.map(|(key, name)| (key.as_str(), name.as_str()))
		.collect();
	let mut faulty = Vec::new();
	let mut without_primary = Vec::new();
	let mut missing = Vec::new();
	let mut underprotected = Vec::new();
	let mut out_of_reach = 0;
	let keys = registry.keys()?;
	for key in &keys {
		let meta = match registry.load(key) {
			Ok(meta) => meta,
			Err(error) => {
				faulty.push(error.to_string());
				continue;
			}
		};
		if meta.primary.is_none() {
			without_primary.push(format!("{}: {}", key, meta.purpose));
		}

		let mut copies = 0;
		let mut is_reachable = false;
		for name in meta.locations() {
			let Some(root) = locator.roots.get(name) else {
				faulty.push(format!("{} names an unknown root, {}", key, name));
				continue;
			};
			if root.retired.is_some() {
				continue;
			}
			let scanned = selected.get(name);
			let is_replica = meta.primary.as_deref() != Some(name);
			let is_backed_up = is_replica
				&& listings.get(name).is_some_and(|backups| backups.contains_key(key));
			let is_taken_on_trust = scanned.is_none()
				|| (is_replica && unlisted.contains_key(name));
			let is_copy = is_backed_up || is_taken_on_trust || marked.contains(&(key, name));
			if !is_copy && scanned.is_some_and(|path| !path.join(key).is_dir()) {
				missing.push(format!("{} is not on {}", key, name));
				continue;
			}
			is_reachable |= locator.connected().contains_key(name);
			if is_copy {
				copies += 1;
			}
		}
		if copies < 2 {
			underprotected.push(format!("{}: {}", key, meta.purpose));
		}
		if !is_reachable && meta.locations().next().is_some() {
			out_of_reach += 1;
		}
	}

	let not_connected: Vec<String> = locator.roots.iter()
		.filter(|(name, root)| root.retired.is_none() && !locator.connected().contains_key(*name))
		.map(|(name, _)| name.clone())
		.collect();
	let now = Timestamp::now();
	let backups: Vec<String> = listings.iter()
		.map(|(name, backups)| summarize(registry, name, backups, now))
		.collect();
	let unlisted: Vec<String> = unlisted.iter()
		.map(|(name, reason)| format!("{}: {}", name, reason))
		.collect();
	print_section("not connected", &not_connected);
	print_section("backups", &backups);
	print_section("backups that could not be listed (taken on trust)", &unlisted);
	print_section("newly recorded", &recorded);
	print_section("faulty metadata", &faulty);
	print_section("without a primary", &without_primary);
	print_section("missing (recorded, but not there)", &missing);
	print_section("underprotected (fewer than 2 copies)", &underprotected);
	print_section("strays (marked with a key that isn't in the registry)", &strays);
	print_section("renamed outside sf (rename back to the key)", &renamed);
	print_section("unmarked (named with a registered key, but without a marker)", &unmarked);
	print_section("unreadable markers", &unreadable);
	print_section("other keyed directories, neither marked nor registered", &others);

	eprintln!(
		"audit: {} registered, {} root{} scanned, {} newly recorded, {} out of reach, {} without a primary, {} missing, {} underprotected, {} strays, {} renamed, {} unmarked",
		keys.len(),
		selected.len(),
		if selected.len() == 1 { "" } else { "s" },
		recorded.len(),
		out_of_reach,
		without_primary.len(),
		missing.len(),
		underprotected.len(),
		strays.len(),
		renamed.len(),
		unmarked.len(),
	);
	let has_issues = [
		&faulty, &without_primary, &missing, &underprotected, &strays, &renamed, &unmarked,
		&unreadable, &unlisted,
	].iter().any(|lines| !lines.is_empty());
	if !has_issues && contents_root.is_some() && recording.is_ok() {
		eprintln!("  all clear");
	}
	recording
		.map(|_| ())
		.map_err(|error| format!("could not record the copies found: {}", error).into())
}
