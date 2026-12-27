use crate::commands::Context;
use crate::db::DirectoryFilter;
use crate::embed::{self, EmbeddingClient, EmbeddingIdentity};
use crate::picker::{self, PickerItem};

struct ScoredResult {
	key: String,
	purpose: String,
	score: f32,
	has_docs: bool,
}

fn pick(
	context: Context,
	items: &[PickerItem],
	title: &str,
) -> Result<(), Box<dyn std::error::Error>> {
	if let Some(selected_key) = picker::run_picker(items, title) {
		let dir_path = context.locator.find_key(&selected_key)
			.ok_or_else(|| format!("no accessible location for {}", selected_key))?;
		println!("{}", dir_path.display());
		context.db.record_visit(&selected_key)?;
	}
	Ok(())
}

pub fn list(context: Context) -> Result<(), Box<dyn std::error::Error>> {
	let items: Vec<PickerItem> = context.db.search_directories(&DirectoryFilter::default())?
		.into_iter()
		.map(|row| PickerItem { key: row.key, display: row.purpose, score: None })
		.collect();
	if items.is_empty() {
		eprintln!("no directories yet; run `sf sync` if the registry has some");
		return Ok(());
	}
	pick(context, &items, "list")
}

pub fn run(
	context: Context,
	client: Option<&dyn EmbeddingClient>,
	query: Option<String>,
	filter: &DirectoryFilter,
) -> Result<(), Box<dyn std::error::Error>> {
	let Context { db, config, .. } = context;
	let candidates = db.search_directories(filter)?;

	if candidates.is_empty() {
		eprintln!("no matching directories");
		return Ok(());
	}

	let results: Vec<ScoredResult> = match query {
		Some(ref query_text) => {
			let client = client.ok_or("embedding client required for semantic search")?;
			let query_embedding = client.embed(query_text)?;
			let identity = EmbeddingIdentity::from_config(config);

			let mut scored: Vec<ScoredResult> = Vec::new();
			let mut missing = 0;
			let mut mismatched = 0;
			for row in &candidates {
				let stored = match db.get_embedding(&row.key)? {
					Some(stored) => stored,
					None => {
						missing += 1;
						continue;
					}
				};
				if !identity.matches_stored(stored.backend.as_deref(), stored.model.as_deref()) {
					mismatched += 1;
					continue;
				}
				let stored_embedding = match embed::bytes_to_embedding(&stored.bytes) {
					Ok(vector) => vector,
					Err(error) => {
						eprintln!("  (skipping {}: {})", row.key, error);
						continue;
					}
				};
				let score = embed::cosine_similarity(&query_embedding, &stored_embedding);
				scored.push(ScoredResult {
					key: row.key.clone(),
					purpose: row.purpose.clone(),
					score,
					has_docs: row.has_docs,
				});
			}

			if missing > 0 {
				eprintln!(
					"  ({} director{} skipped: no embedding; run `sf sync`)",
					missing,
					if missing == 1 { "y" } else { "ies" },
				);
			}
			if mismatched > 0 {
				eprintln!(
					"  ({} director{} skipped: not embedded with `{}`; run `sf sync`)",
					mismatched,
					if mismatched == 1 { "y" } else { "ies" },
					identity,
				);
			}

			scored.sort_by(|a, b| {
				b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal)
			});

			scored.retain(|r| r.score >= config.min_similarity);
			scored.truncate(config.max_search_results);
			scored
		}
		None => {
			candidates.iter()
				.map(|row| ScoredResult {
					key: row.key.clone(),
					purpose: row.purpose.clone(),
					score: 0.0,
					has_docs: row.has_docs,
				})
				.collect()
		}
	};

	if results.is_empty() {
		eprintln!("no results (do you need to run `sf sync`?)");
		return Ok(());
	}

	let has_scores = query.is_some();
	let show_doc_warnings = has_scores && config.warn_no_docs;
	let items: Vec<PickerItem> = results.iter()
		.map(|r| {
			let display = if !r.has_docs && show_doc_warnings {
				format!("{} (!)", r.purpose)
			} else {
				r.purpose.clone()
			};
			PickerItem {
				key: r.key.clone(),
				display,
				score: if has_scores { Some(r.score) } else { None },
			}
		})
		.collect();

	let any_no_docs = show_doc_warnings && results.iter().any(|r| !r.has_docs);
	if any_no_docs {
		eprintln!("  (!) = no docs; score may be unreliable");
	}

	pick(context, &items, "search")
}
