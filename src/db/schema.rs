use std::cmp::Reverse;
use std::fs::OpenOptions;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use jiff::Timestamp;
use rusqlite::{Connection, params};
use serde_json;

use crate::embed::EmbeddingIdentity;
use crate::meta::{self, DirMeta, Status};

#[allow(non_upper_case_globals)]
const current_schema_version: i32 = 7;

pub struct Database {
	connection: Connection,
}

impl Database {
	pub fn open(path: &Path) -> Result<Self, Box<dyn std::error::Error>> {
		if let Some(parent) = path.parent() {
			std::fs::create_dir_all(parent)?;
		}
		let connection = Connection::open(path)?;
		connection.execute_batch("PRAGMA foreign_keys = ON;")?;
		Ok(Self { connection })
	}

	fn version(&self) -> Result<i32, Box<dyn std::error::Error>> {
		Ok(self.connection.query_row("PRAGMA user_version", [], |row| row.get(0))?)
	}

	pub fn is_current(&self) -> Result<bool, Box<dyn std::error::Error>> {
		Ok(self.version()? == current_schema_version)
	}

	pub fn initialize(&self) -> Result<(), Box<dyn std::error::Error>> {
		let version = self.version()?;
		if version > current_schema_version {
			return Err(format!(
				"database schema version {} is newer than this build of sf supports ({}); upgrade sf",
				version, current_schema_version,
			).into());
		}
		if version < current_schema_version && self.has_tables()? {
			self.back_up(version)?;
		}
		if version < 1 {
			self.migrate_to_version_1()?;
		}
		if version < 2 {
			self.migrate_to_version_2()?;
		}
		if version < 3 {
			self.migrate_to_version_3()?;
		}
		if version < 4 {
			self.migrate_to_version_4()?;
		}
		if version < 5 {
			self.migrate_to_version_5()?;
		}
		if version < 6 {
			self.migrate_to_version_6()?;
		}
		if version < 7 {
			self.migrate_to_version_7()?;
		}
		Ok(())
	}

	fn has_tables(&self) -> Result<bool, Box<dyn std::error::Error>> {
		let count: i64 = self.connection.query_row(
			"SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'", [], |row| row.get(0),
		)?;
		Ok(count > 0)
	}

	fn back_up(&self, version: i32) -> Result<(), Box<dyn std::error::Error>> {
		let Some(path) = self.connection.path().filter(|path| !path.is_empty()) else {
			return Ok(());
		};
		let stamp = Timestamp::now().strftime("%Y%m%dT%H%M%SZ");
		let backup_path = format!("{}.v{}-{}", path, version, stamp);

		// VACUUM INTO accepts an existing file if it is empty, and keeps its mode
		OpenOptions::new()
			.write(true)
			.create_new(true)
			.mode(0o600)
			.open(&backup_path)
			.map_err(|error| format!("could not create {}: {}", backup_path, error))?;
		self.connection.execute("VACUUM INTO ?1", params![backup_path])
			.map_err(|error| format!("could not back up the database: {}", error))?;
		eprintln!("backed up the database to {} before upgrading it", backup_path);
		Ok(())
	}

	fn migrate_to_version_1(&self) -> Result<(), Box<dyn std::error::Error>> {
		self.connection.execute_batch(
			"CREATE TABLE IF NOT EXISTS directories (
				key TEXT PRIMARY KEY,
				created TEXT NOT NULL,
				purpose TEXT NOT NULL,
				author TEXT NOT NULL,
				tags TEXT NOT NULL DEFAULT '[]',
				embedding BLOB,
				content_hash TEXT,
				has_docs INTEGER NOT NULL DEFAULT 0
			);

			CREATE TABLE IF NOT EXISTS locations (
				key TEXT NOT NULL,
				mount_path TEXT NOT NULL,
				PRIMARY KEY (key, mount_path),
				FOREIGN KEY (key) REFERENCES directories(key)
			);

			CREATE TABLE IF NOT EXISTS visits (
				id INTEGER PRIMARY KEY AUTOINCREMENT,
				key TEXT NOT NULL,
				FOREIGN KEY (key) REFERENCES directories(key)
			);"
		)?;
		if !self.column_exists("visits", "visited_at")? {
			self.connection.execute("ALTER TABLE visits ADD COLUMN visited_at TEXT", [])?;
		}
		self.connection.pragma_update(None, "user_version", 1)?;
		Ok(())
	}

	fn migrate_to_version_2(&self) -> Result<(), Box<dyn std::error::Error>> {
		if !self.column_exists("directories", "embedding_model")? {
			self.connection.execute("ALTER TABLE directories ADD COLUMN embedding_model TEXT", [])?;
		}
		self.connection.pragma_update(None, "user_version", 2)?;
		Ok(())
	}

	fn migrate_to_version_3(&self) -> Result<(), Box<dyn std::error::Error>> {
		if !self.column_exists("directories", "embedding_backend")? {
			self.connection.execute("ALTER TABLE directories ADD COLUMN embedding_backend TEXT", [])?;
		}
		self.connection.pragma_update(None, "user_version", 3)?;
		Ok(())
	}

	fn migrate_to_version_4(&self) -> Result<(), Box<dyn std::error::Error>> {
		if !self.column_exists("directories", "source_name")? {
			self.connection.execute("ALTER TABLE directories ADD COLUMN source_name TEXT", [])?;
		}
		self.connection.pragma_update(None, "user_version", 4)?;
		Ok(())
	}

	fn migrate_to_version_5(&self) -> Result<(), Box<dyn std::error::Error>> {
		if !self.column_exists("directories", "status")? {
			self.connection.execute("ALTER TABLE directories ADD COLUMN status TEXT", [])?;
		}
		self.connection.pragma_update(None, "user_version", 5)?;
		Ok(())
	}

	// directories and locations come back from the registry repo, but visits exist only here
	fn migrate_to_version_6(&self) -> Result<(), Box<dyn std::error::Error>> {
		self.connection.execute_batch(
			"BEGIN;

			ALTER TABLE visits RENAME TO old_visits;
			CREATE TABLE visits (
				id INTEGER PRIMARY KEY AUTOINCREMENT,
				key TEXT NOT NULL,
				visited_at TEXT
			);
			INSERT INTO visits (id, key, visited_at) SELECT id, key, visited_at FROM old_visits;
			DROP TABLE old_visits;

			DROP TABLE locations;
			CREATE TABLE locations (
				key TEXT NOT NULL,
				mount_path TEXT NOT NULL,
				PRIMARY KEY (key, mount_path)
			);

			DROP TABLE directories;
			CREATE TABLE directories (
				key TEXT PRIMARY KEY,
				purpose TEXT NOT NULL,
				tags TEXT NOT NULL DEFAULT '[]',
				status TEXT,
				created_at TEXT NOT NULL,
				created_by TEXT NOT NULL,
				created_from TEXT,
				embedding BLOB,
				embedding_backend TEXT,
				embedding_model TEXT,
				content_hash TEXT,
				has_docs INTEGER NOT NULL DEFAULT 0
			);

			PRAGMA user_version = 6;
			COMMIT;"
		)?;
		Ok(())
	}

	fn migrate_to_version_7(&self) -> Result<(), Box<dyn std::error::Error>> {
		self.connection.execute_batch(
			"BEGIN;
			DROP TABLE locations;
			CREATE TABLE root_paths (
				id TEXT PRIMARY KEY,
				path TEXT NOT NULL
			);
			PRAGMA user_version = 7;
			COMMIT;"
		)?;
		Ok(())
	}

	fn column_exists(&self, table: &str, column: &str) -> Result<bool, Box<dyn std::error::Error>> {
		let mut statement = self.connection.prepare(&format!("PRAGMA table_info({})", table))?;
		let names = statement.query_map([], |row| row.get::<_, String>(1))?
			.collect::<Result<Vec<_>, _>>()?;
		Ok(names.iter().any(|name| name == column))
	}

	pub fn upsert_directory(
		&self,
		key: &str,
		meta: &DirMeta,
	) -> Result<(), Box<dyn std::error::Error>> {
		self.connection.execute(
			"INSERT INTO directories
				(key, purpose, tags, status, created_at, created_by, created_from)
				VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
				ON CONFLICT (key) DO UPDATE SET
					purpose = excluded.purpose,
					tags = excluded.tags,
					status = excluded.status,
					created_at = excluded.created_at,
					created_by = excluded.created_by,
					created_from = excluded.created_from",
			params![
				key,
				meta.purpose,
				serde_json::to_string(&meta.tags)?,
				meta.status,
				meta.created.at.to_string(),
				meta.created.by,
				meta.created.from,
			],
		)?;
		Ok(())
	}

	pub fn remove_directory(&self, key: &str) -> Result<(), Box<dyn std::error::Error>> {
		self.connection.execute("DELETE FROM directories WHERE key = ?1", params![key])?;
		Ok(())
	}

	pub fn remember_root(&self, id: &str, path: &str) -> Result<(), Box<dyn std::error::Error>> {
		self.connection.execute(
			"INSERT INTO root_paths (id, path) VALUES (?1, ?2)
				ON CONFLICT (id) DO UPDATE SET path = excluded.path",
			params![id, path],
		)?;
		Ok(())
	}

	pub fn root_paths(&self) -> Result<Vec<String>, Box<dyn std::error::Error>> {
		let mut statement = self.connection.prepare("SELECT path FROM root_paths")?;
		let paths = statement.query_map([], |row| row.get(0))?.collect::<Result<Vec<_>, _>>()?;
		Ok(paths)
	}

	pub fn record_visit(&self, key: &str) -> Result<(), Box<dyn std::error::Error>> {
		let visited_at = Timestamp::from_second(Timestamp::now().as_second())?.to_string();
		self.connection.execute(
			"INSERT INTO visits (key, visited_at) VALUES (?1, ?2)",
			params![key, visited_at],
		)?;
		Ok(())
	}

	pub fn get_directory(&self, key: &str) -> Result<Option<DirectoryRow>, Box<dyn std::error::Error>> {
		let mut statement = self.connection.prepare(
			&format!("SELECT {} FROM directories WHERE key = ?1", row_columns)
		)?;
		let mut rows = statement.query_map(params![key], directory_row)?;
		match rows.next() {
			Some(row) => Ok(Some(row?)),
			None => Ok(None),
		}
	}

	pub fn get_visits(&self) -> Result<Vec<String>, Box<dyn std::error::Error>> {
		let mut statement = self.connection.prepare(
			"SELECT key FROM visits ORDER BY id"
		)?;
		let keys = statement.query_map([], |row| {
			row.get::<_, String>(0)
		})?.collect::<Result<Vec<_>, _>>()?;
		Ok(keys)
	}

	pub fn search_directories(
		&self,
		filter: &DirectoryFilter,
	) -> Result<Vec<DirectoryRow>, Box<dyn std::error::Error>> {
		let mut clauses = Vec::new();
		let mut param_values: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::new();

		if let Some(by) = &filter.by {
			clauses.push(format!("created_by = ?{}", param_values.len() + 1));
			param_values.push(Box::new(by.to_string()));
		}
		if let Some(from) = &filter.from {
			clauses.push(format!("created_from = ?{} COLLATE NOCASE", param_values.len() + 1));
			param_values.push(Box::new(from.to_string()));
		}
		if let Some(status) = filter.status {
			clauses.push(format!("COALESCE(status, 'active') = ?{}", param_values.len() + 1));
			param_values.push(Box::new(status.label()));
		}

		let mut sql = format!("SELECT {} FROM directories", row_columns);
		if !clauses.is_empty() {
			sql.push_str(" WHERE ");
			sql.push_str(&clauses.join(" AND "));
		}

		let mut statement = self.connection.prepare(&sql)?;
		let params: Vec<&dyn rusqlite::types::ToSql> = param_values.iter()
			.map(|p| p.as_ref())
			.collect();
		let mut rows = statement.query_map(params.as_slice(), directory_row)?
			.collect::<Result<Vec<_>, _>>()?;
		if let Some(since) = filter.since {
			rows.retain(|row| meta::instant(&row.created_at) >= Some(since));
		}
		if let Some(tags) = &filter.tags {
			rows.retain(|row| tags.iter().any(|tag| row.tags().contains(tag)));
		}
		rows.sort_by_cached_key(|row| Reverse(meta::instant(&row.created_at)));
		Ok(rows)
	}

	pub fn get_all_directories(&self) -> Result<Vec<DirectoryRow>, Box<dyn std::error::Error>> {
		self.search_directories(&DirectoryFilter::default())
	}

	pub fn get_embedding(&self, key: &str) -> Result<Option<StoredEmbedding>, Box<dyn std::error::Error>> {
		let mut statement = self.connection.prepare(
			"SELECT embedding, embedding_backend, embedding_model FROM directories WHERE key = ?1"
		)?;
		let mut rows = statement.query_map(params![key], |row| {
			Ok((
				row.get::<_, Option<Vec<u8>>>(0)?,
				row.get::<_, Option<String>>(1)?,
				row.get::<_, Option<String>>(2)?,
			))
		})?;
		match rows.next() {
			Some(row) => {
				let (bytes, backend, model) = row?;
				Ok(bytes.map(|bytes| StoredEmbedding { bytes, backend, model }))
			}
			None => Ok(None),
		}
	}

	pub fn set_embedding(
		&self,
		key: &str,
		embedding: &[u8],
		identity: &EmbeddingIdentity,
		content_hash: &str,
		has_docs: bool,
	) -> Result<(), Box<dyn std::error::Error>> {
		self.connection.execute(
			"UPDATE directories SET embedding = ?1, embedding_backend = ?2, embedding_model = ?3, content_hash = ?4, has_docs = ?5 WHERE key = ?6",
			params![embedding, identity.backend, identity.model, content_hash, has_docs as i32, key],
		)?;
		Ok(())
	}

	pub fn set_has_docs(&self, key: &str, has_docs: bool) -> Result<(), Box<dyn std::error::Error>> {
		self.connection.execute(
			"UPDATE directories SET has_docs = ?1 WHERE key = ?2",
			params![has_docs as i32, key],
		)?;
		Ok(())
	}

	pub fn get_embedding_state(&self, key: &str) -> Result<EmbeddingState, Box<dyn std::error::Error>> {
		let mut statement = self.connection.prepare(
			"SELECT content_hash, embedding_backend, embedding_model FROM directories WHERE key = ?1"
		)?;
		let mut rows = statement.query_map(params![key], |row| {
			Ok(EmbeddingState {
				content_hash: row.get(0)?,
				backend: row.get(1)?,
				model: row.get(2)?,
			})
		})?;
		match rows.next() {
			Some(row) => Ok(row?),
			None => Ok(EmbeddingState { content_hash: None, backend: None, model: None }),
		}
	}
}

#[derive(Default, PartialEq)]
pub struct DirectoryFilter {
	pub by: Option<String>,
	pub from: Option<String>,
	pub since: Option<Timestamp>,
	pub status: Option<Status>,
	pub tags: Option<Vec<String>>,
}

impl DirectoryFilter {
	pub fn is_empty(&self) -> bool {
		*self == Self::default()
	}
}

pub struct StoredEmbedding {
	pub bytes: Vec<u8>,
	pub backend: Option<String>,
	pub model: Option<String>,
}

pub struct EmbeddingState {
	pub content_hash: Option<String>,
	pub backend: Option<String>,
	pub model: Option<String>,
}

impl EmbeddingState {
	pub fn is_current(&self, content_hash: &str, identity: &EmbeddingIdentity) -> bool {
		self.content_hash.as_deref() == Some(content_hash)
			&& identity.matches_stored(self.backend.as_deref(), self.model.as_deref())
	}
}

pub struct DirectoryRow {
	pub key: String,
	pub purpose: String,
	pub tags_json: String,
	pub status: Option<String>,
	pub created_at: String,
	pub created_by: String,
	pub created_from: Option<String>,
	pub has_docs: bool,
}

#[allow(non_upper_case_globals)]
const row_columns: &str =
	"key, purpose, tags, status, created_at, created_by, created_from, has_docs";

fn directory_row(row: &rusqlite::Row) -> rusqlite::Result<DirectoryRow> {
	Ok(DirectoryRow {
		key: row.get(0)?,
		purpose: row.get(1)?,
		tags_json: row.get(2)?,
		status: row.get(3)?,
		created_at: row.get(4)?,
		created_by: row.get(5)?,
		created_from: row.get(6)?,
		has_docs: row.get::<_, i32>(7)? != 0,
	})
}

impl DirectoryRow {
	pub fn tags(&self) -> Vec<String> {
		serde_json::from_str(&self.tags_json).unwrap_or_default()
	}

	pub fn mirrors(&self, meta: &DirMeta) -> bool {
		self.purpose == meta.purpose
			&& self.tags() == meta.tags
			&& self.status == meta.status
			&& self.created_at == meta.created.at.to_string()
			&& self.created_by == meta.created.by
			&& self.created_from == meta.created.from
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use rusqlite::Connection;

	fn meta(at: &str, purpose: &str, by: &str, tags: &[&str]) -> DirMeta {
		let tags = tags.iter().map(|tag| tag.to_string()).collect();
		let mut meta = DirMeta::new(purpose.to_string(), by.to_string(), tags).unwrap();
		meta.created.at = at.parse().unwrap();
		meta
	}

	fn identity(backend: &str, model: &str) -> EmbeddingIdentity {
		EmbeddingIdentity {
			backend: backend.to_string(),
			model: model.to_string(),
		}
	}

	fn matching_keys(db: &Database, filter: DirectoryFilter) -> Vec<String> {
		db.search_directories(&filter).unwrap().into_iter().map(|row| row.key).collect()
	}

	fn test_db() -> Database {
		let connection = Connection::open_in_memory().unwrap();
		connection.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
		let db = Database { connection };
		db.initialize().unwrap();
		db
	}

	#[test]
	fn initialize_versions_and_is_idempotent() {
		let db = test_db();
		let version: i32 = db.connection
			.query_row("PRAGMA user_version", [], |row| row.get(0))
			.unwrap();
		assert_eq!(version, current_schema_version);
		db.initialize().unwrap();
	}

	#[test]
	fn newer_schema_versions_are_rejected() {
		let db = test_db();
		db.connection.pragma_update(None, "user_version", 99).unwrap();
		assert!(db.initialize().is_err());
	}

	fn temp_db_path(name: &str) -> std::path::PathBuf {
		let dir = std::env::temp_dir()
			.join(format!("sf_backup_{}_{}", std::process::id(), name));
		std::fs::create_dir_all(&dir).unwrap();
		dir.join("sf.db")
	}

	fn backups_beside(path: &Path) -> Vec<std::path::PathBuf> {
		std::fs::read_dir(path.parent().unwrap()).unwrap()
			.map(|entry| entry.unwrap().path())
			.filter(|found| found.to_string_lossy().contains("sf.db.v"))
			.collect()
	}

	#[test]
	fn an_upgrade_leaves_a_private_copy_of_the_old_database() {
		use std::os::unix::fs::PermissionsExt;

		let path = temp_db_path("upgrade");
		let db = Database::open(&path).unwrap();
		db.migrate_to_version_1().unwrap();
		db.connection.execute(
			"INSERT INTO directories (key, created, purpose, author) VALUES ('abc123', '2026-01-01', 'p', 'm')",
			[],
		).unwrap();
		db.connection.execute("INSERT INTO visits (key) VALUES ('abc123')", []).unwrap();
		db.initialize().unwrap();
		db.initialize().unwrap();
		assert!(db.get_all_directories().unwrap().is_empty());
		assert_eq!(db.get_visits().unwrap(), ["abc123"]);

		let backups = backups_beside(&path);
		assert_eq!(backups.len(), 1);
		assert!(backups[0].to_string_lossy().contains("sf.db.v1-"));
		assert_eq!(std::fs::metadata(&backups[0]).unwrap().permissions().mode() & 0o777, 0o600);

		let copy = Database::open(&backups[0]).unwrap();
		assert!(!copy.column_exists("directories", "embedding_model").unwrap());
		let purpose: String = copy.connection
			.query_row("SELECT purpose FROM directories WHERE key = 'abc123'", [], |row| row.get(0))
			.unwrap();
		assert_eq!(purpose, "p");
		std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
	}

	#[test]
	fn a_new_database_has_nothing_to_back_up() {
		let path = temp_db_path("fresh");
		Database::open(&path).unwrap().initialize().unwrap();
		assert!(backups_beside(&path).is_empty());
		std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
	}

	#[test]
	fn directory_roundtrip_with_tags() {
		let db = test_db();
		db.upsert_directory("abc123", &meta("2026-01-01", "purpose", "author", &["x", "y"])).unwrap();
		let row = db.get_directory("abc123").unwrap().unwrap();
		assert_eq!(row.purpose, "purpose");
		assert_eq!(row.tags(), vec!["x".to_string(), "y".to_string()]);
		assert!(db.get_directory("zzz999").unwrap().is_none());
	}

	#[test]
	fn upserting_again_rewrites_every_mirrored_field() {
		let db = test_db();
		db.upsert_directory("abc123", &meta("2026-01-01", "old", "alice", &["x"])).unwrap();
		db.upsert_directory("abc123", &meta("2026-06-01", "new", "bob", &["y"])).unwrap();
		let row = db.get_directory("abc123").unwrap().unwrap();
		assert_eq!(row.created_at, "2026-06-01");
		assert_eq!(row.purpose, "new");
		assert_eq!(row.created_by, "bob");
		assert_eq!(row.tags(), vec!["y".to_string()]);
	}

	#[test]
	fn the_source_round_trips_and_filters_case_insensitively() {
		let db = test_db();
		let mut cloned = meta("2026-01-01", "a checkout", "m", &[]);
		cloned.created.from = Some("sf".to_string());
		db.upsert_directory("aaa", &cloned).unwrap();
		db.upsert_directory("bbb", &meta("2026-01-01", "unrelated", "m", &[])).unwrap();

		let row = db.get_directory("aaa").unwrap().unwrap();
		assert_eq!(row.created_from.as_deref(), Some("sf"));
		assert!(db.get_directory("bbb").unwrap().unwrap().created_from.is_none());

		let from = |source: &str| DirectoryFilter {
			from: Some(source.to_string()),
			..Default::default()
		};
		assert_eq!(matching_keys(&db, from("SF")), ["aaa"]);
		assert!(matching_keys(&db, from("other")).is_empty());
	}

	#[test]
	fn mirrors_tracks_every_field_the_row_carries() {
		let db = test_db();
		let original = meta("2026-01-01", "p", "m", &["x"]);
		db.upsert_directory("abc123", &original).unwrap();
		let row = db.get_directory("abc123").unwrap().unwrap();
		assert!(row.mirrors(&original));

		for changed in [
			meta("2026-02-01", "p", "m", &["x"]),
			meta("2026-01-01", "q", "m", &["x"]),
			meta("2026-01-01", "p", "n", &["x"]),
			meta("2026-01-01", "p", "m", &["y"]),
		] {
			assert!(!row.mirrors(&changed));
		}

		let mut with_source = original.clone();
		with_source.created.from = Some("myproject".to_string());
		assert!(!row.mirrors(&with_source));

		let mut with_status = original.clone();
		with_status.status = Some("done".to_string());
		assert!(!row.mirrors(&with_status));
	}

	#[test]
	fn search_filters_by_creator_since_and_tags() {
		let db = test_db();
		db.upsert_directory("aaa", &meta("2025-01-01", "p", "alice", &["julia"])).unwrap();
		db.upsert_directory("bbb", &meta("2026-01-01", "p", "bob", &["rust"])).unwrap();

		let by_creator = DirectoryFilter {
			by: Some("alice".to_string()),
			..Default::default()
		};
		assert_eq!(matching_keys(&db, by_creator), ["aaa"]);

		let recent = DirectoryFilter {
			since: meta::instant("2025-06-01"),
			..Default::default()
		};
		assert_eq!(matching_keys(&db, recent), ["bbb"]);

		let tagged = DirectoryFilter {
			tags: Some(vec!["rust".to_string()]),
			..Default::default()
		};
		assert_eq!(matching_keys(&db, tagged), ["bbb"]);
	}

	#[test]
	fn an_absent_status_counts_as_active() {
		let db = test_db();
		for (key, status) in [("aaa", None), ("bbb", Some("active")), ("ccc", Some("done"))] {
			let mut with_status = meta("2026-01-01", "p", "m", &[]);
			with_status.status = status.map(str::to_string);
			db.upsert_directory(key, &with_status).unwrap();
		}
		let in_status = |status| DirectoryFilter { status: Some(status), ..Default::default() };
		assert_eq!(matching_keys(&db, in_status(Status::Active)), ["aaa", "bbb"]);
		assert_eq!(matching_keys(&db, in_status(Status::Done)), ["ccc"]);
		assert!(matching_keys(&db, in_status(Status::Abandoned)).is_empty());
	}

	#[test]
	fn results_are_ordered_by_instant_rather_than_text() {
		let db = test_db();
		db.upsert_directory("aaa", &meta("2026-03-06T01:00:00+09:00", "p", "m", &[])).unwrap();
		db.upsert_directory("bbb", &meta("2026-03-05T12:00:00-05:00", "p", "m", &[])).unwrap();
		assert_eq!(matching_keys(&db, DirectoryFilter::default()), ["bbb", "aaa"]);

		let between = DirectoryFilter {
			since: meta::instant("2026-03-05T16:30:00Z"),
			..Default::default()
		};
		assert_eq!(matching_keys(&db, between), ["bbb"]);
	}

	#[test]
	fn removing_a_directory_keeps_its_visits() {
		let db = test_db();
		db.upsert_directory("abc123", &meta("2026-01-01", "p", "a", &[])).unwrap();
		db.record_visit("abc123").unwrap();
		db.remove_directory("abc123").unwrap();
		assert!(db.get_directory("abc123").unwrap().is_none());
		assert_eq!(db.get_visits().unwrap(), ["abc123"]);
	}

	#[test]
	fn upserting_again_keeps_the_embedding() {
		let db = test_db();
		db.upsert_directory("abc123", &meta("2026-01-01", "p", "a", &[])).unwrap();
		db.set_embedding("abc123", &[1, 2, 3, 4], &identity("ollama", "m"), "h", true).unwrap();
		db.upsert_directory("abc123", &meta("2026-01-01", "q", "a", &[])).unwrap();
		assert_eq!(db.get_embedding("abc123").unwrap().unwrap().bytes, [1, 2, 3, 4]);
	}

	#[test]
	fn visits_carry_utc_timestamps() {
		let db = test_db();
		db.upsert_directory("abc123", &meta("2026-01-01", "p", "a", &[])).unwrap();
		db.record_visit("abc123").unwrap();
		let visited_at: String = db.connection
			.query_row("SELECT visited_at FROM visits", [], |row| row.get(0))
			.unwrap();
		assert!(visited_at.contains('T'));
		assert!(visited_at.ends_with('Z'));
	}

	#[test]
	fn embedding_state_currency_rules() {
		let db = test_db();
		db.upsert_directory("abc123", &meta("2026-01-01", "p", "a", &[])).unwrap();
		db.set_embedding("abc123", &[0u8; 8], &identity("ollama", "model-one"), "hash-one", true).unwrap();

		let state = db.get_embedding_state("abc123").unwrap();
		assert!(state.is_current("hash-one", &identity("ollama", "model-one")));
		assert!(!state.is_current("hash-two", &identity("ollama", "model-one")));
		assert!(!state.is_current("hash-one", &identity("ollama", "model-two")));
	}

	#[test]
	fn same_model_name_on_another_backend_is_stale() {
		let db = test_db();
		db.upsert_directory("abc123", &meta("2026-01-01", "p", "a", &[])).unwrap();
		db.set_embedding("abc123", &[0u8; 8], &identity("ollama", "shared-name"), "hash-one", true).unwrap();
		let state = db.get_embedding_state("abc123").unwrap();
		assert!(state.is_current("hash-one", &identity("ollama", "shared-name")));
		assert!(!state.is_current("hash-one", &identity("openai", "shared-name")));
	}

	#[test]
	fn colons_in_model_names_survive_storage() {
		let db = test_db();
		db.upsert_directory("abc123", &meta("2026-01-01", "p", "a", &[])).unwrap();
		db.set_embedding("abc123", &[0u8; 8], &identity("ollama", "qwen3-embedding:8b"), "h", true).unwrap();
		let stored = db.get_embedding("abc123").unwrap().unwrap();
		assert_eq!(stored.model.as_deref(), Some("qwen3-embedding:8b"));
		assert_eq!(stored.backend.as_deref(), Some("ollama"));
	}

	#[test]
	fn rows_predating_a_column_are_grandfathered() {
		let db = test_db();
		db.upsert_directory("abc123", &meta("2026-01-01", "p", "a", &[])).unwrap();
		db.set_embedding("abc123", &[0u8; 8], &identity("ollama", "model-one"), "hash-one", true).unwrap();

		db.connection.execute("UPDATE directories SET embedding_backend = NULL", []).unwrap();
		let without_backend = db.get_embedding_state("abc123").unwrap();
		assert!(without_backend.is_current("hash-one", &identity("openai", "model-one")));
		assert!(!without_backend.is_current("hash-one", &identity("openai", "model-two")));

		db.connection.execute("UPDATE directories SET embedding_model = NULL", []).unwrap();
		let legacy = db.get_embedding_state("abc123").unwrap();
		assert!(legacy.is_current("hash-one", &identity("anything", "any-model")));
		assert!(!legacy.is_current("hash-two", &identity("anything", "any-model")));
	}

	#[test]
	fn stored_embedding_carries_backend_and_model() {
		let db = test_db();
		db.upsert_directory("abc123", &meta("2026-01-01", "p", "a", &[])).unwrap();
		assert!(db.get_embedding("abc123").unwrap().is_none());
		db.set_embedding("abc123", &[1, 2, 3, 4], &identity("openai", "m"), "h", true).unwrap();
		let stored = db.get_embedding("abc123").unwrap().unwrap();
		assert_eq!(stored.bytes, vec![1, 2, 3, 4]);
		assert_eq!(stored.backend.as_deref(), Some("openai"));
		assert_eq!(stored.model.as_deref(), Some("m"));
	}

	#[test]
	fn a_root_is_remembered_where_it_was_last_seen() {
		let db = test_db();
		db.remember_root("id", "/Volumes/Samsung").unwrap();
		db.remember_root("id", "/Volumes/Samsung 1").unwrap();
		assert_eq!(db.root_paths().unwrap(), ["/Volumes/Samsung 1"]);
	}
}
