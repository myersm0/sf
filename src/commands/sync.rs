use crate::commands::{report_unfinished, Context};
use crate::db::Database;
use crate::embed::{self, EmbeddingClient, EmbeddingIdentity};
use crate::meta::validate;
use crate::registry::Registry;

fn forget_unregistered(
	registry: &Registry,
	db: &Database,
) -> Result<(), Box<dyn std::error::Error>> {
	for row in db.get_all_directories()? {
		if !registry.contains(&row.key) {
			db.remove_directory(&row.key)?;
			eprintln!("  forget {}: no longer in the registry", row.key);
		}
	}
	Ok(())
}

pub fn run(
	context: Context,
	client: &dyn EmbeddingClient,
	force: bool,
) -> Result<(), Box<dyn std::error::Error>> {
	let Context { registry, db, locator, config } = context;
	report_unfinished(registry)?;
	forget_unregistered(registry, db)?;

	let identity = EmbeddingIdentity::from_config(config);

	let mut updated = 0;
	let mut skipped = 0;
	let mut errors = 0;
	let mut reconciled = 0;
	let mut no_docs = Vec::new();

	for key in &registry.keys()? {
		let meta = match registry.load(key) {
			Ok(meta) => meta,
			Err(error) => {
				eprintln!("  skip {}: {}", key, error);
				errors += 1;
				continue;
			}
		};
		if validate::has_errors(&validate::check(&meta)) {
			eprintln!("  skip {}: metadata has errors; see `sf validate {}`", key, key);
			errors += 1;
			continue;
		}

		let row = db.get_directory(key)?;
		if !row.as_ref().is_some_and(|row| row.mirrors(&meta)) {
			db.upsert_directory(key, &meta)?;
			eprintln!("  reconcile {}: metadata changed in the registry", key);
			reconciled += 1;
		}

		let Some(dir_path) = locator.find_key(key) else {
			eprintln!("  skip {}: no accessible location", key);
			skipped += 1;
			continue;
		};
		if validate::has_errors(&validate::check_in_directory(&meta, &dir_path)) {
			eprintln!("  skip {}: metadata has errors; see `sf validate {}`", key, key);
			errors += 1;
			continue;
		}

		let content = embed::gather_text(&dir_path, &meta);
		let hash = embed::compute_content_hash(&content.text);

		if !content.has_docs {
			no_docs.push(key.clone());
			if row.is_some_and(|row| row.has_docs) {
				db.set_has_docs(key, false)?;
			}
			if !force && config.warn_no_docs {
				eprintln!("  skip {}: no docs (use --force to embed anyway)", key);
				skipped += 1;
				continue;
			}
		}

		let state = db.get_embedding_state(key)?;
		if state.is_current(&hash, &identity) {
			skipped += 1;
			continue;
		}

		eprint!("  embed {} ({} chars)...", key, content.text.len());
		match client.embed(&content.text) {
			Ok(embedding) => {
				let bytes = embed::embedding_to_bytes(&embedding);
				db.set_embedding(key, &bytes, &identity, &hash, content.has_docs)?;
				eprintln!(" ok");
				updated += 1;
			}
			Err(e) => {
				eprintln!(" error: {}", e);
				errors += 1;
			}
		}
	}

	if !no_docs.is_empty() && !force && config.warn_no_docs {
		eprintln!(
			"\n  {} director{} without docs: {}",
			no_docs.len(),
			if no_docs.len() == 1 { "y" } else { "ies" },
			no_docs.join(", "),
		);
	}

	eprintln!(
		"sync complete: {} embedded, {} unchanged, {} reconciled, {} errors",
		updated, skipped, reconciled, errors,
	);

	Ok(())
}
