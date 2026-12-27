use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

struct FakeEmbedder {
	url: String,
	received: Arc<Mutex<Vec<String>>>,
}

impl FakeEmbedder {
	fn start() -> Self {
		let listener = TcpListener::bind("127.0.0.1:0").unwrap();
		let url = format!("http://{}", listener.local_addr().unwrap());
		let received = Arc::new(Mutex::new(Vec::new()));
		let log = Arc::clone(&received);
		std::thread::spawn(move || {
			for stream in listener.incoming().flatten() {
				answer(stream, &log);
			}
		});
		Self { url, received }
	}
}

fn answer(mut stream: TcpStream, log: &Mutex<Vec<String>>) {
	let mut reader = BufReader::new(stream.try_clone().unwrap());
	let mut length = 0;
	loop {
		let mut line = String::new();
		reader.read_line(&mut line).unwrap();
		if line.trim().is_empty() {
			break;
		}
		if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
			length = value.trim().parse().unwrap();
		}
	}
	let mut body = vec![0; length];
	reader.read_exact(&mut body).unwrap();

	let request: serde_json::Value = serde_json::from_slice(&body).unwrap();
	let input = request["input"].as_str().unwrap().to_string();
	let reply = serde_json::json!({ "embeddings": [word_counts(&input)] }).to_string();
	log.lock().unwrap().push(input);
	write!(
		stream,
		"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
		reply.len(), reply,
	).unwrap();
}

// texts sharing words score as similar, which is enough to rank results
fn word_counts(text: &str) -> Vec<f32> {
	let mut counts = vec![0.0; 256];
	for word in text.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()) {
		let slot = word.to_lowercase().bytes()
			.fold(7usize, |hash, byte| hash.wrapping_mul(31).wrapping_add(byte as usize));
		counts[slot % 256] += 1.0;
	}
	counts
}

struct Outcome {
	code: i32,
	stdout: String,
	stderr: String,
}

impl Outcome {
	#[track_caller]
	fn succeeded(self) -> Self {
		assert_eq!(self.code, 0, "stderr:\n{}", self.stderr);
		self
	}

	#[track_caller]
	fn failed_with(self, code: i32, message: &str) -> Self {
		assert_eq!(self.code, code, "stderr:\n{}", self.stderr);
		assert!(self.stderr.contains(message), "stderr:\n{}", self.stderr);
		self
	}
}

#[allow(non_upper_case_globals)]
static sandbox_count: AtomicUsize = AtomicUsize::new(0);

struct Sandbox {
	root: PathBuf,
	embedder: FakeEmbedder,
}

impl Sandbox {
	fn new() -> Self {
		let sandbox = Self::without_registry();
		sandbox.sf(&["init"]).succeeded();
		sandbox
	}

	fn without_registry() -> Self {
		let root = std::env::temp_dir().join(format!(
			"sf_cli_{}_{}", std::process::id(), sandbox_count.fetch_add(1, Ordering::Relaxed),
		));
		std::fs::create_dir_all(root.join("contents")).unwrap();
		std::fs::create_dir_all(root.join("tmp")).unwrap();
		let sandbox = Self {
			root: std::fs::canonicalize(root).unwrap(),
			embedder: FakeEmbedder::start(),
		};
		let config = format!(
			"# scratch\ncontents_path = {:?}\nvolume_paths = [{:?}]\ndb_path = {:?}\nollama_url = {:?}\nmin_similarity = 0.1\n",
			sandbox.contents(), sandbox.root.join("volumes"), sandbox.db_path(), sandbox.embedder.url,
		);
		std::fs::write(sandbox.config_path(), config).unwrap();
		sandbox.write(".gitconfig", "[user]\n\tname = tester\n\temail = tester@example.com\n");
		sandbox
	}

	fn contents(&self) -> PathBuf {
		self.root.join("contents")
	}

	fn config_path(&self) -> PathBuf {
		self.root.join("config.toml")
	}

	fn db_path(&self) -> PathBuf {
		self.root.join("cache").join("sf.db")
	}

	fn registry_key(&self) -> String {
		read_toml(&self.config_path())["registry"].as_str().unwrap().to_string()
	}

	fn registry(&self) -> PathBuf {
		self.contents().join(self.registry_key())
	}

	fn directories_besides_registry(&self) -> Vec<PathBuf> {
		std::fs::read_dir(self.contents()).unwrap()
			.map(|entry| entry.unwrap().path())
			.filter(|path| path.is_dir() && *path != self.registry())
			.collect()
	}

	fn key_file(&self, key: &str) -> PathBuf {
		self.registry().join("keys").join(format!("{}.toml", key))
	}

	fn command(&self, args: &[&str]) -> Command {
		let mut command = Command::new(env!("CARGO_BIN_EXE_sf"));
		command.args(args)
			.env("HOME", &self.root)
			.env("USER", "tester")
			.env("SF_CONFIG", self.config_path())
			.env("TMPDIR", self.root.join("tmp"))
			.stdin(Stdio::null());
		isolate_git(&mut command);
		// without a controlling terminal, the picker lists its results and returns
		unsafe {
			command.pre_exec(|| {
				libc::setsid();
				Ok(())
			});
		}
		command
	}

	fn sf(&self, args: &[&str]) -> Outcome {
		run(&mut self.command(args))
	}

	fn git(&self, dir: &Path, args: &[&str]) -> String {
		let mut command = Command::new("git");
		command.arg("-C").arg(dir).args(args).env("HOME", &self.root);
		isolate_git(&mut command);
		run(&mut command).succeeded().stdout
	}

	fn log(&self) -> Vec<String> {
		self.git(&self.registry(), &["log", "--format=%s"]).lines().map(str::to_string).collect()
	}

	#[track_caller]
	fn assert_registry_is_clean(&self) {
		assert_eq!(self.git(&self.registry(), &["status", "--porcelain"]), "");
	}

	fn drafts(&self) -> Vec<PathBuf> {
		std::fs::read_dir(self.root.join("tmp")).unwrap()
			.map(|entry| entry.unwrap().path())
			.collect()
	}

	fn write(&self, relative_path: &str, contents: &str) -> PathBuf {
		let path = self.root.join(relative_path);
		std::fs::create_dir_all(path.parent().unwrap()).unwrap();
		std::fs::write(&path, contents).unwrap();
		path
	}

	fn import(&self, key: &str, purpose: &str) -> PathBuf {
		self.write(&format!("contents/{}/README.md", key), &format!("# {}\n", purpose));
		self.sf(&["import", key, "--purpose", purpose, "--by", "m", "--at", "2026-03-06"]).succeeded();
		self.contents().join(key)
	}

	fn add_drive(&self, name: &str) -> PathBuf {
		let drive = self.root.join("volumes").join(name);
		std::fs::create_dir_all(&drive).unwrap();
		self.sf(&["roots", "add", drive.to_str().unwrap(), "--name", name]).succeeded();
		drive
	}

	fn copy_to(&self, drive: &Path, key: &str) {
		let copied = Command::new("cp").arg("-R")
			.arg(self.contents().join(key)).arg(drive)
			.status().unwrap();
		assert!(copied.success());
	}

	fn embedded_texts(&self) -> Vec<String> {
		self.embedder.received.lock().unwrap().clone()
	}
}

impl Drop for Sandbox {
	fn drop(&mut self) {
		let _ = std::fs::remove_dir_all(&self.root);
	}
}

fn isolate_git(command: &mut Command) {
	for (name, _) in std::env::vars_os() {
		if name.to_string_lossy().starts_with("GIT_") {
			command.env_remove(name);
		}
	}
	command.env("GIT_CONFIG_NOSYSTEM", "1").env_remove("XDG_CONFIG_HOME");
}

fn run(command: &mut Command) -> Outcome {
	let output = command.output().unwrap();
	Outcome {
		code: output.status.code().unwrap(),
		stdout: String::from_utf8(output.stdout).unwrap(),
		stderr: String::from_utf8(output.stderr).unwrap(),
	}
}

fn meta_toml(purpose: &str) -> String {
	format!(
		"schema = 1\npurpose = \"{}\"\ntags = []\nprimary = \"contents\"\n\n[created]\nat = 2026-03-06\nby = \"m\"\n",
		purpose,
	)
}

fn read_toml(path: &Path) -> toml::Table {
	std::fs::read_to_string(path).unwrap().parse().unwrap()
}

fn key_of(created: &Outcome) -> String {
	let dir = PathBuf::from(created.stdout.trim());
	dir.file_name().unwrap().to_str().unwrap().to_string()
}

#[test]
fn a_new_directory_is_marked_registered_and_described() {
	let sandbox = Sandbox::new();
	let created = sandbox
		.sf(&["new", "--purpose", "tide tables", "--tags", "sea,moon"])
		.succeeded();
	let key = key_of(&created);

	let marker = std::fs::read_to_string(sandbox.contents().join(&key).join(".sf")).unwrap();
	assert_eq!(marker, format!("schema = 1\nkey = \"{}\"\n", key));

	let meta = read_toml(&sandbox.key_file(&key));
	assert_eq!(meta["schema"].as_integer(), Some(1));
	assert_eq!(meta["created"]["by"].as_str(), Some("tester"));
	assert!(meta["created"]["at"].as_datetime().unwrap().offset.is_some());

	let info = sandbox.sf(&["info", &key.to_uppercase()]).succeeded();
	assert!(info.stderr.contains("tide tables"));
	assert!(info.stderr.contains("sea, moon"));
}

#[test]
fn each_change_is_one_commit_with_trailers() {
	let sandbox = Sandbox::new();
	sandbox.import("aaaaaa", "tide tables");
	let key = key_of(&sandbox.sf(&["new", "--purpose", "star charts"]).succeeded());
	assert_eq!(sandbox.log(), [format!("new {}", key), "import aaaaaa".into(), format!("init {}", sandbox.registry_key())]);

	let trailers = sandbox.git(&sandbox.registry(), &["log", "-1", "--format=%(trailers)"]);
	assert_eq!(trailers.trim(), format!("Sf-Command: new\nSf-Key: {}", key));
	sandbox.assert_registry_is_clean();
}

#[test]
fn a_commit_leaves_unrelated_edits_alone() {
	let sandbox = Sandbox::new();
	sandbox.import("aaaaaa", "tide tables");
	let by_hand = meta_toml("tide tables, revised");
	std::fs::write(sandbox.key_file("aaaaaa"), &by_hand).unwrap();
	sandbox.git(&sandbox.registry(), &["add", "keys/aaaaaa.toml"]);

	sandbox.import("bbbbbb", "star charts");
	let changed = sandbox.git(&sandbox.registry(), &["show", "--name-only", "--format="]);
	assert_eq!(changed.trim(), "keys/bbbbbb.toml");
	let synced = sandbox.sf(&["sync"]).succeeded();
	assert!(synced.stderr.contains("uncommitted changes:\n    M  keys/aaaaaa.toml"));
}

#[test]
fn signing_follows_git_and_a_failed_commit_changes_nothing() {
	let sandbox = Sandbox::new();
	sandbox.import("aaaaaa", "tide tables");
	sandbox.write(
		".gitconfig",
		"[user]\n\tname = tester\n\temail = tester@example.com\n[commit]\n\tgpgsign = true\n[gpg]\n\tprogram = false\n",
	);

	sandbox.sf(&["new", "--purpose", "star charts"]).failed_with(1, "git commit failed");
	assert_eq!(sandbox.directories_besides_registry().len(), 1);

	std::fs::create_dir(sandbox.contents().join("project")).unwrap();
	sandbox.sf(&["import", "project", "--force", "--purpose", "p", "--at", "2026-03-06"])
		.failed_with(1, "git commit failed");
	assert!(sandbox.contents().join("project").is_dir());
	assert!(!sandbox.contents().join("project/.sf").exists());

	edit_with(&sandbox, "s/tide tables/sea charts/").failed_with(1, "git commit failed");
	assert_eq!(read_toml(&sandbox.key_file("aaaaaa"))["purpose"].as_str(), Some("tide tables"));
	assert_eq!(sandbox.log().len(), 2);
	sandbox.assert_registry_is_clean();
}

#[test]
fn edits_made_by_hand_are_never_swept_into_a_commit() {
	let sandbox = Sandbox::new();
	let drive = sandbox.add_drive("samsung");
	for key in ["aaaaaa", "bbbbbb"] {
		sandbox.import(key, "tide tables");
		sandbox.copy_to(&drive, key);
	}
	let by_hand = meta_toml("");
	std::fs::write(sandbox.key_file("aaaaaa"), &by_hand).unwrap();

	let audited = sandbox.sf(&["audit"]).failed_with(1, "commit or discard them first:\n   M keys/aaaaaa.toml");
	assert!(audited.stderr.contains("audit: 3 registered"));
	edit_with(&sandbox, "s/x/y/").failed_with(1, "commit or discard them first");
	assert_eq!(sandbox.log()[0], "import bbbbbb");
	assert_eq!(std::fs::read_to_string(sandbox.key_file("aaaaaa")).unwrap(), by_hand);
	assert!(sandbox.sf(&["validate"]).stderr.contains("uncommitted changes:\n     M keys/aaaaaa.toml"));

	sandbox.git(&sandbox.registry(), &["checkout", "-q", "--", "keys/aaaaaa.toml"]);
	assert!(sandbox.sf(&["audit"]).succeeded().stderr.contains("2 newly recorded"));
}

#[test]
fn nothing_is_committed_off_a_branch_or_during_a_merge() {
	let sandbox = Sandbox::new();
	sandbox.import("aaaaaa", "tide tables");
	let registry = sandbox.registry();
	let new = ["new", "--purpose", "star charts"];

	sandbox.git(&registry, &["checkout", "-q", "--detach"]);
	sandbox.sf(&new).failed_with(1, "isn't on a branch");
	assert!(sandbox.sf(&["audit"]).succeeded().stderr.contains("isn't on a branch"));
	sandbox.git(&registry, &["switch", "-q", "-"]);

	sandbox.git(&registry, &["switch", "-qc", "other"]);
	sandbox.git(&registry, &["commit", "-q", "--allow-empty", "-m", "elsewhere"]);
	sandbox.git(&registry, &["switch", "-q", "-"]);
	sandbox.git(&registry, &["merge", "-q", "--no-ff", "--no-commit", "other"]);
	sandbox.sf(&new).failed_with(1, "has a merge under way");
	assert_eq!(sandbox.directories_besides_registry().len(), 1);

	sandbox.git(&registry, &["merge", "--abort"]);
	sandbox.sf(&new).succeeded();
}

#[test]
fn a_failed_commit_puts_back_every_file() {
	let sandbox = Sandbox::new();
	let drive = sandbox.add_drive("samsung");
	for key in ["aaaaaa", "bbbbbb", "cccccc"] {
		sandbox.import(key, "tide tables");
		sandbox.copy_to(&drive, key);
	}
	let index_lock = sandbox.registry().join(".git/index.lock");
	std::fs::write(&index_lock, "").unwrap();
	let audited = sandbox.sf(&["audit"]).failed_with(1, "git add failed");
	assert!(!audited.stderr.contains("could not undo"));
	std::fs::remove_file(&index_lock).unwrap();
	sandbox.assert_registry_is_clean();
	assert!(sandbox.sf(&["audit"]).succeeded().stderr.contains("3 newly recorded"));
}

#[test]
fn an_interrupted_commit_is_undone() {
	let sandbox = Sandbox::new();
	let started = sandbox.root.join("started");
	let hook = sandbox.registry().join(".git/hooks/pre-commit");
	std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
	std::fs::write(&hook, format!("#!/bin/sh\ntouch '{}'\nexec sleep 30\n", started.display())).unwrap();
	std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();

	let child = sandbox.command(&["new", "--purpose", "star charts"])
		.stdout(Stdio::piped()).stderr(Stdio::piped())
		.spawn().unwrap();
	let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
	while !started.exists() {
		assert!(std::time::Instant::now() < deadline, "the commit never started");
		std::thread::sleep(std::time::Duration::from_millis(20));
	}
	// the sandbox starts sf in a session of its own, so this reaches only sf and git
	unsafe { libc::kill(-(child.id() as i32), libc::SIGINT) };
	let output = child.wait_with_output().unwrap();
	assert_eq!(output.status.code(), Some(1));
	assert!(String::from_utf8_lossy(&output.stderr).contains("git commit failed"));

	std::fs::remove_file(&hook).unwrap();
	assert!(sandbox.directories_besides_registry().is_empty());
	assert_eq!(sandbox.log().len(), 1);
	sandbox.assert_registry_is_clean();
}

#[test]
fn concurrent_writers_take_turns() {
	let sandbox = Sandbox::new();
	std::thread::scope(|scope| {
		for _ in 0..8 {
			scope.spawn(|| sandbox.sf(&["new", "--purpose", "tide tables"]).succeeded());
		}
	});
	assert_eq!(sandbox.log().len(), 9);
	sandbox.assert_registry_is_clean();
}

#[test]
fn init_makes_a_registry_that_tracks_itself() {
	let sandbox = Sandbox::without_registry();
	sandbox.sf(&["new", "--purpose", "x"]).failed_with(1, "no registry is set; run `sf init`");
	let started = sandbox.sf(&["init", "--purpose", "personal registry"]).succeeded();

	let key = sandbox.registry_key();
	assert_eq!(PathBuf::from(started.stdout.trim()), sandbox.registry());
	assert_eq!(key_of(&started), key);
	assert!(std::fs::read_to_string(sandbox.config_path()).unwrap().starts_with("# scratch\n"));
	assert_eq!(read_toml(&sandbox.registry().join(".sf"))["key"].as_str(), Some(key.as_str()));
	assert!(sandbox.sf(&["info", &key]).succeeded().stderr.contains("personal registry"));
	sandbox.sf(&["validate"]).succeeded();
	assert!(sandbox.sf(&["audit"]).succeeded().stderr.contains("0 missing, 1 underprotected, 0 strays"));
	assert!(sandbox.sf(&["sync"]).succeeded().stderr.contains("1 embedded"));
	sandbox.assert_registry_is_clean();
}

#[test]
fn the_config_chooses_between_registries() {
	let sandbox = Sandbox::new();
	sandbox.import("aaaaaa", "tide tables");
	let first = sandbox.registry_key();
	sandbox.sf(&["init"]).failed_with(1, "remove that line to start another");

	let config = std::fs::read_to_string(sandbox.config_path()).unwrap();
	let without_registry: String = config.lines()
		.filter(|line| !line.starts_with("registry"))
		.map(|line| format!("{}\n", line))
		.collect();
	std::fs::write(sandbox.config_path(), without_registry).unwrap();
	sandbox.sf(&["init"]).succeeded();
	assert_ne!(sandbox.registry_key(), first);
	sandbox.sf(&["info", "aaaaaa"]).failed_with(1, "key not found");

	std::fs::write(sandbox.config_path(), &config).unwrap();
	sandbox.sf(&["info", "aaaaaa"]).succeeded();

	std::fs::write(sandbox.config_path(), config.replace(&first, "ffffff")).unwrap();
	sandbox.sf(&["info", "aaaaaa"]).failed_with(1, "there is no registry at");
}

#[test]
fn an_ordinary_repository_is_not_taken_for_a_registry() {
	let sandbox = Sandbox::new();
	let project = sandbox.import("aaaaaa", "tide tables");
	sandbox.git(&project, &["init", "-q"]);
	sandbox.git(&project, &["add", "-A"]);
	sandbox.git(&project, &["commit", "-qm", "x"]);
	let old = sandbox.write("old/bbbbbb/README.md", "x");
	let old = old.ancestors().nth(2).unwrap();
	let config = std::fs::read_to_string(sandbox.config_path()).unwrap();
	std::fs::write(
		sandbox.config_path(), config.replace(&sandbox.registry_key(), "aaaaaa"),
	).unwrap();

	let contents = sandbox.contents();
	for args in [
		vec!["reserve", "--scan", old.to_str().unwrap()],
		vec!["roots", "add", contents.to_str().unwrap(), "--name", "mac"],
	] {
		sandbox.sf(&args).failed_with(1, "aaaaaa is a git repository, but not a registry");
	}
	assert_eq!(sandbox.git(&project, &["rev-list", "--count", "HEAD"]).trim(), "1");
	assert_eq!(sandbox.git(&project, &["status", "--porcelain"]), "");
}

#[test]
fn init_leaves_nothing_behind_when_git_refuses() {
	let sandbox = Sandbox::without_registry();
	sandbox.write(".gitconfig", "[user]\n\tuseConfigOnly = true\n");
	sandbox.sf(&["init"]).failed_with(1, "git commit failed");
	assert_eq!(std::fs::read_dir(sandbox.contents()).unwrap().count(), 0);
	sandbox.write(".gitconfig", "[user]\n\tname = tester\n\temail = tester@example.com\n");
	sandbox.sf(&["init"]).succeeded();
}

#[test]
fn init_creates_the_default_config_if_there_is_none() {
	let sandbox = Sandbox::without_registry();
	let run_default = |args: &[&str]| {
		run(sandbox.command(args).env_remove("SF_CONFIG").env_remove("XDG_DATA_HOME"))
	};
	run_default(&["init"]).succeeded();
	run_default(&["validate"]).succeeded();
}

#[test]
fn a_lost_cache_is_rebuilt_from_the_registry() {
	let sandbox = Sandbox::new();
	sandbox.import("aaaaaa", "tide tables");
	std::fs::remove_file(sandbox.db_path()).unwrap();
	sandbox.sf(&["sync"]).succeeded();
	assert!(sandbox.sf(&["search", "tide"]).succeeded().stderr.contains("1) aaaaaa"));
	assert!(sandbox.sf(&["info", "aaaaaa"]).stderr.contains("contents/aaaaaa"));

	sandbox.git(&sandbox.registry(), &["rm", "-q", "keys/aaaaaa.toml"]);
	assert!(sandbox.sf(&["sync"]).succeeded().stderr.contains("forget aaaaaa"));
	assert!(!sandbox.sf(&["list"]).stderr.contains("aaaaaa"));
}

#[test]
fn search_ranks_what_sync_embedded() {
	let sandbox = Sandbox::new();
	sandbox.import("aaaaaa", "linear algebra lecture notes");
	sandbox.import("bbbbbb", "sourdough bread recipes");
	sandbox.sf(&["sync"]).succeeded();
	assert_eq!(sandbox.embedded_texts().len(), 3);

	let found = sandbox.sf(&["search", "algebra lecture"]).succeeded();
	assert!(found.stderr.contains("1) aaaaaa"), "stderr:\n{}", found.stderr);
	assert!(!found.stderr.contains("bbbbbb"));

	sandbox.sf(&["sync"]).succeeded();
	assert_eq!(sandbox.embedded_texts().len(), 4);
}

#[test]
fn import_takes_its_metadata_from_flags() {
	let sandbox = Sandbox::new();
	std::fs::create_dir(sandbox.contents().join("aaaaaa")).unwrap();
	sandbox.sf(&[
		"import", "aaaaaa", "--purpose", "tide tables", "--by", "m", "--tags", "sea",
		"--status", "done", "--at", "2024-03-06",
	]).succeeded();

	let meta = read_toml(&sandbox.key_file("aaaaaa"));
	assert_eq!(meta["purpose"].as_str(), Some("tide tables"));
	assert_eq!(meta["status"].as_str(), Some("done"));
	assert_eq!(meta["created"]["at"].as_datetime().unwrap().to_string(), "2024-03-06");
	assert!(meta["created"].get("from").is_none());
}

#[test]
fn import_without_a_terminal_names_the_flag_it_needs() {
	let sandbox = Sandbox::new();
	std::fs::create_dir(sandbox.contents().join("aaaaaa")).unwrap();
	sandbox.sf(&["import", "aaaaaa"]).failed_with(1, "--purpose is required");
	sandbox.sf(&["import", "aaaaaa", "--purpose", "p"]).failed_with(1, "--at is required");
	sandbox.sf(&["import", "aaaaaa", "--purpose", "p", "--at", "2024-03-06T09:00:00"])
		.failed_with(1, "a date and time with an offset");
	sandbox.sf(&["import", "aaaaaa", "--at", "March"]).failed_with(2, "expected a date");
	assert!(!sandbox.contents().join("aaaaaa/.sf").exists());
}

#[test]
fn importing_an_unkeyed_directory_renames_it_and_records_its_name() {
	let sandbox = Sandbox::new();
	std::fs::create_dir(sandbox.contents().join("project")).unwrap();
	sandbox.sf(&["import", "project", "--force", "--purpose", "p", "--at", "2024-03-06"]).succeeded();
	let dir = &sandbox.directories_besides_registry()[0];
	let key = dir.file_name().unwrap().to_str().unwrap().to_string();

	assert_eq!(read_toml(&sandbox.key_file(&key))["created"]["from"].as_str(), Some("project"));
	assert!(sandbox.sf(&["search", "--from", "PROJECT"]).stderr.contains(&key));
}

#[test]
fn metadata_files_inside_a_directory_are_ordinary_content() {
	let sandbox = Sandbox::new();
	let old = sandbox.write("contents/aaaaaa/.meta.json", "{ not even json");
	sandbox.import("aaaaaa", "tide tables");
	assert_eq!(std::fs::read_to_string(old).unwrap(), "{ not even json");
	sandbox.sf(&["validate"]).succeeded();
}

#[test]
fn an_older_copy_of_a_registered_key_is_not_taken_for_a_replica() {
	let sandbox = Sandbox::new();
	sandbox.import("aaaaaa", "tide tables");
	sandbox.write("volumes/samsung/aaaaaa/.meta.json", "{}");
	let drive = sandbox.add_drive("samsung");

	sandbox.sf(&["import", "aaaaaa", "--path", drive.to_str().unwrap()]).failed_with(1, "has no marker");
	let audited = sandbox.sf(&["audit"]).succeeded();
	assert!(audited.stderr.contains("but without a marker):\n    aaaaaa on samsung"));
	assert!(audited.stderr.contains("0 newly recorded"));
	assert!(!std::fs::read_to_string(sandbox.key_file("aaaaaa")).unwrap().contains("replicas"));
}

#[test]
fn audit_records_the_copies_it_finds_in_one_commit() {
	let sandbox = Sandbox::new();
	sandbox.import("aaaaaa", "tide tables");
	sandbox.import("bbbbbb", "star charts");
	let samsung = sandbox.add_drive("samsung");
	let seagate = sandbox.add_drive("seagate");
	for (drive, key) in [(&samsung, "aaaaaa"), (&seagate, "aaaaaa"), (&seagate, "bbbbbb")] {
		sandbox.copy_to(drive, key);
	}

	let audited = sandbox.sf(&["audit"]).succeeded();
	assert!(audited.stderr.contains("aaaaaa has a replica on samsung"));
	assert_eq!(sandbox.log()[0], "record 3 locations");
	let meta = read_toml(&sandbox.key_file("aaaaaa"));
	assert_eq!(meta["primary"].as_str(), Some("contents"));
	assert_eq!(meta["replicas"].to_string(), r#"["samsung", "seagate"]"#);

	let commits = sandbox.log().len();
	assert!(sandbox.sf(&["audit"]).succeeded().stderr.contains("0 newly recorded"));
	assert_eq!(sandbox.log().len(), commits);
	sandbox.assert_registry_is_clean();
}

#[test]
fn a_drive_is_recognized_wherever_it_mounts() {
	let sandbox = Sandbox::new();
	sandbox.import("aaaaaa", "tide tables");
	std::fs::create_dir_all(sandbox.root.join("volumes/Samsung/contents")).unwrap();
	let drive = sandbox.root.join("volumes/Samsung/contents");
	sandbox.copy_to(&drive, "aaaaaa");
	sandbox.sf(&["roots", "add", drive.to_str().unwrap(), "--name", "samsung"]).succeeded();

	std::fs::rename(sandbox.root.join("volumes/Samsung"), sandbox.root.join("volumes/Samsung 1")).unwrap();
	let listed = sandbox.sf(&["roots", "list"]).succeeded();
	assert!(listed.stderr.contains("volumes/Samsung 1/contents"), "{}", listed.stderr);

	std::fs::rename(sandbox.contents().join("aaaaaa"), sandbox.root.join("elsewhere")).unwrap();
	let info = sandbox.sf(&["info", "aaaaaa"]).succeeded();
	assert!(info.stderr.contains("path:     ") && info.stderr.contains("Samsung 1/contents/aaaaaa"));
	assert!(sandbox.sf(&["audit"]).succeeded().stderr.contains("aaaaaa is not on contents"));

	std::fs::rename(sandbox.root.join("volumes/Samsung 1"), sandbox.root.join("unplugged")).unwrap();
	let audited = sandbox.sf(&["audit"]).succeeded();
	assert!(audited.stderr.contains("not connected:\n    samsung"));
	assert!(!audited.stderr.contains("is not on samsung"));
}

#[test]
fn adding_the_contents_root_records_primaries_for_what_is_there() {
	let sandbox = Sandbox::new();
	sandbox.import("aaaaaa", "tide tables");
	for key in ["aaaaaa".to_string(), sandbox.registry_key()] {
		let text = std::fs::read_to_string(sandbox.key_file(&key)).unwrap();
		std::fs::write(sandbox.key_file(&key), text.replace("primary = \"contents\"\n", "")).unwrap();
	}
	std::fs::remove_file(sandbox.registry().join("roots.toml")).unwrap();
	std::fs::remove_file(sandbox.contents().join(".sf-root")).unwrap();
	sandbox.git(&sandbox.registry(), &["commit", "-qam", "as before roots existed"]);

	sandbox.sf(&["new", "--purpose", "x"]).failed_with(1, "add it with `sf roots add");
	sandbox.sf(&["info", "aaaaaa"]).succeeded();
	let contents = sandbox.contents();
	let added = sandbox.sf(&["roots", "add", contents.to_str().unwrap(), "--name", "mac"]).succeeded();
	assert!(added.stderr.contains("recorded 2 directories"));
	assert_eq!(sandbox.log()[0], "roots add mac");
	assert_eq!(read_toml(&sandbox.key_file("aaaaaa"))["primary"].as_str(), Some("mac"));
	sandbox.sf(&["new", "--purpose", "x"]).succeeded();
	sandbox.assert_registry_is_clean();
}

#[test]
fn a_root_has_one_name_and_a_name_one_root() {
	let sandbox = Sandbox::new();
	let drive = sandbox.add_drive("samsung");
	let other = sandbox.root.join("other");
	std::fs::create_dir(&other).unwrap();
	sandbox.sf(&["roots", "add", drive.to_str().unwrap(), "--name", "seagate"])
		.failed_with(1, "already registered as samsung");
	sandbox.sf(&["roots", "add", other.to_str().unwrap(), "--name", "samsung"])
		.failed_with(1, "another root is already named samsung");
	assert!(!other.join(".sf-root").exists());
	sandbox.sf(&["roots", "add", other.to_str().unwrap(), "--name", "my drive"])
		.failed_with(2, "letters, digits");
	sandbox.sf(&["roots", "add", drive.to_str().unwrap(), "--name", "samsung"]).succeeded();
}

#[test]
fn a_restored_contents_root_takes_the_place_of_the_lost_one() {
	let sandbox = sandbox_with_backups();
	sandbox.import("aaaaaa", "tide tables");
	add_store(&sandbox, "samsung");
	sandbox.sf(&["push"]).succeeded();
	let marker = sandbox.contents().join(".sf-root");
	let original = std::fs::read_to_string(&marker).unwrap();
	let commits = sandbox.log().len();
	std::fs::remove_file(&marker).unwrap();

	let advice = "--name contents`; otherwise add it under a new name";
	sandbox.sf(&["push"]).failed_with(1, advice);
	let audited = sandbox.sf(&["audit"]).succeeded();
	assert!(audited.stderr.contains(advice) && !audited.stderr.contains("all clear"));

	let contents = sandbox.contents();
	let add = ["roots", "add", contents.to_str().unwrap(), "--name", "contents"];
	let refused = sandbox.sf(&add).failed_with(1, "--force is required");
	assert!(refused.stderr.contains("2 directories are recorded there, and 2 marked directories were found"));
	assert!(!marker.exists());
	sandbox.sf(&[&add[..], &["--force"]].concat()).succeeded();
	assert_eq!(std::fs::read_to_string(&marker).unwrap(), original);
	assert_eq!(sandbox.log().len(), commits);
	assert_eq!(read_toml(&sandbox.key_file("aaaaaa"))["primary"].as_str(), Some("contents"));
	assert!(sandbox.sf(&["push"]).succeeded().stderr.contains("2 backups made"));
	assert!(sandbox.sf(&["audit"]).succeeded().stderr.contains("all clear"));
}

#[test]
fn only_a_root_that_is_neither_connected_nor_retired_can_be_replaced() {
	let sandbox = Sandbox::new();
	let drive = sandbox.add_drive("samsung");
	let other = sandbox.root.join("other");
	std::fs::create_dir(&other).unwrap();
	let add = ["roots", "add", other.to_str().unwrap(), "--name", "samsung", "--force"];
	sandbox.sf(&add).failed_with(1, "another root is already named samsung, at ");
	std::fs::rename(&drive, sandbox.root.join("unplugged")).unwrap();
	sandbox.sf(&["roots", "retire", "samsung"]).succeeded();
	sandbox.sf(&add).failed_with(1, "is retired");
	assert!(!other.join(".sf-root").exists());
}

#[test]
fn a_push_that_backs_up_nothing_fails() {
	let sandbox = sandbox_with_backups();
	add_store(&sandbox, "samsung");
	sandbox.add_drive("laptop");
	let key = sandbox.registry_key();
	let text = std::fs::read_to_string(sandbox.key_file(&key)).unwrap()
		.replace("\"contents\"", "\"laptop\"");
	std::fs::write(sandbox.key_file(&key), text).unwrap();
	sandbox.git(&sandbox.registry(), &["commit", "-qam", "move by hand"]);
	std::fs::rename(sandbox.root.join("volumes/laptop"), sandbox.root.join("unplugged")).unwrap();
	sandbox.sf(&["push"]).failed_with(1, "nothing was backed up");
}

#[test]
fn a_retired_root_no_longer_counts() {
	let sandbox = Sandbox::new();
	sandbox.import("aaaaaa", "tide tables");
	let drive = sandbox.root.join("volumes/samsung");
	std::fs::create_dir_all(&drive).unwrap();
	sandbox.copy_to(&drive, "aaaaaa");
	sandbox.add_drive("samsung");
	assert!(sandbox.sf(&["audit"]).succeeded().stderr.contains("1 underprotected"));

	sandbox.sf(&["roots", "retire", "samsung"]).succeeded();
	assert_eq!(sandbox.log()[0], "roots retire samsung");
	std::fs::rename(&drive, sandbox.root.join("discarded")).unwrap();
	let audited = sandbox.sf(&["audit"]).succeeded();
	assert!(audited.stderr.contains("2 underprotected"));
	assert!(!audited.stderr.contains("not connected"));
	sandbox.sf(&["validate"]).succeeded();

	sandbox.sf(&["roots", "retire", "samsung"]).failed_with(1, "already retired");
	sandbox.sf(&["roots", "retire", "contents"]).failed_with(1, "holds the primary of 2 keys");
	sandbox.sf(&["audit", "samsung"]).failed_with(1, "samsung is retired");
}

#[test]
fn an_unknown_root_is_an_error() {
	let sandbox = Sandbox::new();
	sandbox.import("aaaaaa", "tide tables");
	edit_with(&sandbox, "s/\"contents\"/\"contnts\"/").failed_with(1, "no root is named `contnts`");
	let text = std::fs::read_to_string(sandbox.key_file("aaaaaa")).unwrap();
	std::fs::write(sandbox.key_file("aaaaaa"), text.replace("contents", "contnts")).unwrap();
	sandbox.git(&sandbox.registry(), &["commit", "-qam", "by hand"]);
	sandbox.sf(&["validate"]).failed_with(1, "no root is named `contnts`");
	assert!(sandbox.sf(&["audit"]).succeeded().stderr.contains("aaaaaa names an unknown root, contnts"));
}

#[test]
fn audit_recognizes_a_renamed_directory_by_its_marker() {
	let sandbox = Sandbox::new();
	let dir = sandbox.import("aaaaaa", "tide tables");
	std::fs::rename(&dir, sandbox.contents().join("tides")).unwrap();
	let audited = sandbox.sf(&["audit"]).succeeded();
	assert!(audited.stderr.contains("renamed outside sf"));
	assert!(audited.stderr.contains("contents/tides"));
	sandbox.sf(&["import", "tides"]).failed_with(1, "rename it back to aaaaaa");
}

#[test]
fn a_lost_marker_is_reported_and_restored() {
	let sandbox = Sandbox::new();
	let dir = sandbox.import("aaaaaa", "tide tables");
	std::fs::remove_file(dir.join(".sf")).unwrap();
	assert!(sandbox.sf(&["validate"]).succeeded().stderr.contains("`sf import aaaaaa` restores it"));
	assert!(sandbox.sf(&["audit"]).succeeded().stderr.contains("1 unmarked"));
	sandbox.sf(&["import", "aaaaaa"]).succeeded();
	assert!(sandbox.sf(&["audit"]).succeeded().stderr.contains("0 unmarked"));
}

#[test]
fn an_older_copy_on_a_recorded_root_is_neither_marked_nor_found() {
	let sandbox = Sandbox::new();
	let dir = sandbox.import("aaaaaa", "tide tables");
	let drive = sandbox.add_drive("samsung");
	sandbox.copy_to(&drive, "aaaaaa");
	sandbox.sf(&["audit"]).succeeded();
	std::fs::remove_file(drive.join("aaaaaa/.sf")).unwrap();

	sandbox.sf(&["import", "aaaaaa", "--path", drive.to_str().unwrap()]).failed_with(1, "has no marker");
	assert!(!drive.join("aaaaaa/.sf").exists());
	std::fs::rename(&dir, sandbox.root.join("elsewhere")).unwrap();
	assert!(!sandbox.sf(&["info", "aaaaaa"]).succeeded().stderr.contains("path:"));
	sandbox.sf(&["validate", "aaaaaa"]).failed_with(3, "no accessible location");
}

#[test]
fn an_unmarked_directory_is_not_counted_as_a_copy() {
	let sandbox = Sandbox::new();
	let drive = sandbox.add_drive("samsung");
	sandbox.import("aaaaaa", "tide tables");
	sandbox.copy_to(&drive, "aaaaaa");
	assert!(sandbox.sf(&["audit"]).succeeded().stderr.contains("1 underprotected"));

	std::fs::remove_dir_all(drive.join("aaaaaa")).unwrap();
	std::fs::create_dir(drive.join("aaaaaa")).unwrap();
	let audited = sandbox.sf(&["audit"]).succeeded();
	assert!(audited.stderr.contains("aaaaaa: tide tables"));
	assert!(audited.stderr.contains("2 underprotected"));
	assert!(audited.stderr.contains("0 missing") && audited.stderr.contains("1 unmarked"));

	let audited = sandbox.sf(&["audit", "contents"]).succeeded();
	assert!(audited.stderr.contains("1 underprotected"));
}

#[test]
fn a_clone_is_marked_but_its_git_folder_is_left_alone() {
	let sandbox = Sandbox::new();
	let upstream = sandbox.write("upstream/README.md", "# library\n");
	let upstream = upstream.parent().unwrap();
	sandbox.git(upstream, &["init", "-q"]);
	sandbox.git(upstream, &["add", "-A"]);
	sandbox.git(upstream, &["commit", "-qm", "x"]);
	sandbox.sf(&["clone", upstream.to_str().unwrap(), "--purpose", "a library"]).succeeded();

	let dir = &sandbox.directories_besides_registry()[0];
	assert!(dir.join(".sf").is_file());
	assert_eq!(sandbox.git(dir, &["status", "--porcelain"]), "?? .sf\n");
	let excluded = std::fs::read_to_string(dir.join(".git/info/exclude")).unwrap_or_default();
	assert!(!excluded.contains(".sf"));
	assert!(sandbox.log()[0].starts_with("clone "));
}

#[test]
fn a_repository_that_brings_its_own_marker_is_refused() {
	let sandbox = Sandbox::new();
	let marker = sandbox.write("upstream/.sf", "schema = 1\nkey = \"aaaaaa\"\n");
	let upstream = marker.parent().unwrap();
	sandbox.git(upstream, &["init", "-q"]);
	sandbox.git(upstream, &["add", "-A"]);
	sandbox.git(upstream, &["commit", "-qm", "x"]);
	sandbox.sf(&["clone", upstream.to_str().unwrap()])
		.failed_with(1, "already carries a marker, for key aaaaaa");
	assert_eq!(sandbox.log().len(), 1);
}

#[test]
fn since_takes_dates_and_times_and_refuses_anything_else() {
	let sandbox = Sandbox::new();
	sandbox.import("aaaaaa", "tide tables");
	assert!(sandbox.sf(&["search", "--since", "2026-03-06"]).stderr.contains("aaaaaa"));
	assert!(!sandbox.sf(&["search", "--since", "2026-03-08T00:00:00Z"]).stderr.contains("aaaaaa"));
	sandbox.sf(&["search", "--since", "March"]).failed_with(2, "expected a date");
}

#[test]
fn a_config_file_named_in_the_environment_must_exist() {
	let sandbox = Sandbox::new();
	let absent = sandbox.root.join("absent.toml");
	run(sandbox.command(&["audit"]).env("SF_CONFIG", &absent))
		.failed_with(1, "absent.toml (named by SF_CONFIG)");
	run(sandbox.command(&["audit"]).env("SF_CONFIG", ""))
		.failed_with(1, "SF_CONFIG is set but empty");
}

#[test]
fn the_default_config_file_is_optional() {
	let sandbox = Sandbox::without_registry();
	run(
		sandbox.command(&["audit"])
			.env_remove("SF_CONFIG")
			.env_remove("XDG_DATA_HOME")
	).failed_with(1, "no registry is set");
	assert!(!sandbox.db_path().exists());
}

#[test]
fn an_index_that_leaves_the_directory_is_never_read() {
	let sandbox = Sandbox::new();
	let secret = sandbox.write("secret.txt", "swordfish");
	sandbox.import("aaaaaa", "innocuous");
	let text = format!("index = [{:?}]\n{}", secret, meta_toml("innocuous"));
	std::fs::write(sandbox.key_file("aaaaaa"), text).unwrap();
	sandbox.sf(&["validate"]).failed_with(1, "resolves outside the directory");
	assert!(sandbox.sf(&["sync"]).succeeded().stderr.contains("skip aaaaaa: metadata has errors"));
	assert_eq!(sandbox.embedded_texts().len(), 1);
}

#[test]
fn a_readme_linked_from_outside_is_never_embedded() {
	let sandbox = Sandbox::new();
	let secret = sandbox.write("secret.txt", "swordfish");
	let dir = sandbox.import("aaaaaa", "a project");
	std::fs::remove_file(dir.join("README.md")).unwrap();
	std::os::unix::fs::symlink(&secret, dir.join("README.md")).unwrap();

	let synced = sandbox.sf(&["sync", "--force"]).succeeded();
	assert!(synced.stderr.contains("not reading README.md"), "stderr:\n{}", synced.stderr);
	assert!(sandbox.embedded_texts().contains(&"a project".to_string()));
	assert!(!sandbox.embedded_texts().iter().any(|text| text.contains("swordfish")));
}

#[test]
fn new_refuses_a_blank_purpose_without_leaving_a_directory() {
	let sandbox = Sandbox::new();
	sandbox.sf(&["new", "--purpose", " ", "--tags", "x"]).failed_with(1, "purpose is empty");
	assert_eq!(sandbox.directories_besides_registry().len(), 0);
}

#[test]
fn sync_keeps_the_last_sound_metadata() {
	let sandbox = Sandbox::new();
	sandbox.import("aaaaaa", "tide tables");
	let broken = meta_toml("star charts").replace("2026-03-06", "2026-03-06T09:00:00");
	std::fs::write(sandbox.key_file("aaaaaa"), broken).unwrap();

	let synced = sandbox.sf(&["sync"]).succeeded();
	assert!(synced.stderr.contains("skip aaaaaa: metadata has errors"));
	assert_eq!(sandbox.embedded_texts().len(), 1);
	assert!(sandbox.sf(&["list"]).stderr.contains("tide tables"));
}

fn write_script(sandbox: &Sandbox, name: &str, body: &str) -> PathBuf {
	let script = sandbox.write(name, &format!("#!/bin/sh\n{}\n", body));
	std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
	script
}

fn edit_with(sandbox: &Sandbox, substitution: &str) -> Outcome {
	let editor = write_script(
		sandbox, "editor.sh", "sed \"$1\" \"$2\" > \"$2.new\" && mv \"$2.new\" \"$2\"",
	);
	let editor = format!("'{}' '{}'", editor.display(), substitution);
	run(sandbox.command(&["edit", "aaaaaa"]).env("EDITOR", editor))
}

#[test]
fn an_edit_never_overwrites_a_change_made_meanwhile() {
	let sandbox = Sandbox::new();
	let drive = sandbox.add_drive("samsung");
	sandbox.import("aaaaaa", "tide tables");
	sandbox.copy_to(&drive, "aaaaaa");
	let editor = write_script(&sandbox, "editor.sh", &format!(
		"'{}' audit 2> /dev/null\nprintf '# mine\\n' >> \"$1\"", env!("CARGO_BIN_EXE_sf"),
	));

	run(sandbox.command(&["edit", "aaaaaa"]).env("EDITOR", &editor))
		.failed_with(1, "keys/aaaaaa.toml was changed by something else meanwhile; your edit is kept at");
	assert_eq!(read_toml(&sandbox.key_file("aaaaaa"))["replicas"][0].as_str(), Some("samsung"));
	assert!(std::fs::read_to_string(&sandbox.drafts()[0]).unwrap().ends_with("# mine\n"));
	sandbox.assert_registry_is_clean();

	run(sandbox.command(&["edit", "aaaaaa"]).env("EDITOR", "false"))
		.failed_with(1, "`false` failed, so nothing was changed");
	assert_eq!(sandbox.drafts().len(), 1);
}

#[test]
fn an_edit_succeeds_without_an_embedding_server() {
	let sandbox = Sandbox::new();
	sandbox.import("aaaaaa", "tide tables");
	let config = std::fs::read_to_string(sandbox.config_path()).unwrap();
	std::fs::write(
		sandbox.config_path(), config.replace(&sandbox.embedder.url, "http://127.0.0.1:1"),
	).unwrap();
	let edited = edit_with(&sandbox, "s/tide tables/star charts/").succeeded();
	assert!(edited.stderr.contains("left for the next `sf sync`"));
	assert_eq!(sandbox.log()[0], "edit aaaaaa");
	assert!(sandbox.drafts().is_empty());
}

#[test]
fn edit_commits_sound_metadata_and_discards_unsound() {
	let sandbox = Sandbox::new();
	sandbox.import("aaaaaa", "tide tables");

	edit_with(&sandbox, "s/tide tables/star charts/").succeeded();
	assert_eq!(sandbox.log()[0], "edit aaaaaa");
	let text = std::fs::read_to_string(sandbox.key_file("aaaaaa")).unwrap();
	assert_eq!(text, meta_toml("star charts"));

	edit_with(&sandbox, "s/star charts/ /").failed_with(1, "nothing was changed");
	edit_with(&sandbox, "s/^by = .*/status = \"done\"/").failed_with(1, "unknown field `status`");
	assert_eq!(std::fs::read_to_string(sandbox.key_file("aaaaaa")).unwrap(), text);
	sandbox.assert_registry_is_clean();
}

#[test]
fn metadata_can_be_edited_while_its_directory_is_unreachable() {
	let sandbox = Sandbox::new();
	let dir = sandbox.import("aaaaaa", "tide tables");
	std::fs::rename(dir, sandbox.root.join("unplugged")).unwrap();
	let edited = edit_with(&sandbox, "s/tide tables/star charts/").succeeded();
	assert!(edited.stderr.contains("not re-embedding"));
	assert!(sandbox.sf(&["info", "aaaaaa"]).stderr.contains("star charts"));
}

#[test]
fn validate_distinguishes_sound_faulty_and_incomplete() {
	let sandbox = Sandbox::new();
	sandbox.sf(&["validate"]).succeeded();

	let dir = sandbox.import("aaaaaa", "tide tables");
	sandbox.import("bbbbbb", "star charts");
	sandbox.sf(&["validate"]).succeeded();

	std::fs::rename(&dir, sandbox.root.join("unplugged")).unwrap();
	sandbox.sf(&["validate"]).failed_with(3, "3 checked, 1 of them incompletely, 0 errors");
	sandbox.sf(&["validate", "aaaaaa"]).failed_with(3, "only its metadata was checked");
	sandbox.sf(&["validate", "bbbbbb"]).succeeded();
	sandbox.sf(&["validate", "cccccc"]).failed_with(1, "key not found");

	std::fs::write(sandbox.key_file("bbbbbb"), meta_toml(" ")).unwrap();
	sandbox.sf(&["validate"]).failed_with(1, "1 of them incompletely, 1 error,");
}

#[test]
fn a_status_set_by_hand_is_searchable_after_sync() {
	let sandbox = Sandbox::new();
	sandbox.import("aaaaaa", "tide tables");
	sandbox.import("bbbbbb", "star charts");
	let marked_done = format!("status = \"done\"\n{}", meta_toml("tide tables"));
	std::fs::write(sandbox.key_file("aaaaaa"), marked_done).unwrap();
	sandbox.sf(&["sync"]).succeeded();

	let done = sandbox.sf(&["search", "--status", "done"]).succeeded();
	assert!(done.stderr.contains("aaaaaa") && !done.stderr.contains("bbbbbb"));
	let active = sandbox.sf(&["search", "--status", "active"]).succeeded();
	assert!(active.stderr.contains("bbbbbb") && !active.stderr.contains("aaaaaa"));
	sandbox.sf(&["search", "--status", "paused"]).failed_with(2, "possible values: active, done, abandoned");
}

#[test]
fn new_without_a_terminal_never_prompts() {
	let sandbox = Sandbox::new();
	sandbox.sf(&["new", "--tags", "x"]).failed_with(1, "--purpose is required");
	run(sandbox.command(&["new", "--purpose", "tide tables"]).env_remove("USER"))
		.failed_with(1, "--by is required");

	let created = sandbox.sf(&["new", "--purpose", "tide tables"]).succeeded();
	assert!(!created.stderr.contains("tags"));
	let meta = read_toml(&sandbox.key_file(&key_of(&created)));
	assert!(meta["tags"].as_array().unwrap().is_empty());
	assert!(meta.get("status").is_none());
}

#[test]
fn new_takes_every_field_from_flags() {
	let sandbox = Sandbox::new();
	let created = sandbox.sf(&[
		"new", "--purpose", "tide tables", "--by", "m", "--tags", "sea, moon,", "--status", "done",
	]).succeeded();
	let meta = read_toml(&sandbox.key_file(&key_of(&created)));
	assert_eq!(meta["created"]["by"].as_str(), Some("m"));
	assert_eq!(meta["tags"].to_string(), r#"["sea", "moon"]"#);
	assert_eq!(meta["status"].as_str(), Some("done"));
}

#[test]
fn an_option_missing_its_value_does_not_swallow_the_next_flag() {
	let sandbox = Sandbox::new();
	sandbox.sf(&["new", "--purpose", "--by", "m"])
		.failed_with(2, "a value is required for '--purpose <PURPOSE>'");
	sandbox.sf(&["search", "--by", "--since", "2026-01-01"])
		.failed_with(2, "a value is required for '--by <BY>'");
	sandbox.sf(&["import", "--path", "--force", "aaaaaa"])
		.failed_with(2, "a value is required for '--path <PATH>'");
	assert_eq!(sandbox.directories_besides_registry().len(), 0);
}

#[test]
fn reserve_records_unregistered_keys_once_each() {
	let sandbox = Sandbox::new();
	sandbox.write(".gitignore_global", "*.log\n");
	sandbox.write(
		".gitconfig",
		"[user]\n\tname = tester\n\temail = tester@example.com\n[core]\n\texcludesFile = ~/.gitignore_global\n",
	);
	sandbox.import("aaaaaa", "tide tables");
	for name in ["aaaaaa", "bbbbbb", "CCCCCC", "photos"] {
		std::fs::create_dir_all(sandbox.root.join("drive").join(name)).unwrap();
	}
	let drive = sandbox.root.join("drive");
	let scan = ["reserve", "--scan", drive.to_str().unwrap()];

	assert!(sandbox.sf(&scan).succeeded().stderr.contains("3 keyed directories"));
	assert_eq!(sandbox.log()[0], "reserve 2 keys");
	assert!(sandbox.sf(&scan).succeeded().stderr.contains("0 newly reserved"));
	assert_eq!(sandbox.log().len(), 3);

	let log = std::fs::read_to_string(sandbox.registry().join("reserved.log")).unwrap();
	let keys: Vec<&str> = log.lines().map(|line| line.rsplit(' ').next().unwrap()).collect();
	assert_eq!(keys, ["bbbbbb", "cccccc"]);

	sandbox.import("bbbbbb", "brought up to date");
	sandbox.assert_registry_is_clean();
	sandbox.sf(&["reserve", "--scan", "/absent"]).failed_with(1, "cannot list /absent");
}

#[test]
fn reservations_from_two_clones_merge_without_conflict() {
	let sandbox = Sandbox::new();
	let elsewhere = sandbox.root.join("elsewhere").join(sandbox.registry_key());
	sandbox.git(
		&sandbox.root,
		&["clone", "-q", sandbox.registry().to_str().unwrap(), elsewhere.to_str().unwrap()],
	);
	std::fs::create_dir_all(sandbox.root.join("one/aaaaaa")).unwrap();
	std::fs::create_dir_all(sandbox.root.join("two/bbbbbb")).unwrap();
	let one = sandbox.root.join("one");
	let two = sandbox.root.join("two");
	sandbox.sf(&["reserve", "--scan", one.to_str().unwrap()]).succeeded();

	let config = std::fs::read_to_string(sandbox.config_path()).unwrap();
	let config = config.replace(
		sandbox.contents().to_str().unwrap(), elsewhere.parent().unwrap().to_str().unwrap(),
	);
	let other_config = sandbox.write("elsewhere.toml", &config);
	run(sandbox.command(&["reserve", "--scan", two.to_str().unwrap()]).env("SF_CONFIG", other_config))
		.succeeded();

	sandbox.git(&sandbox.registry(), &["pull", "-q", "--no-rebase", "--no-edit", elsewhere.to_str().unwrap()]);
	let log = std::fs::read_to_string(sandbox.registry().join("reserved.log")).unwrap();
	assert!(log.contains("aaaaaa") && log.contains("bbbbbb") && !log.contains("<<<<"));
}

#[allow(non_upper_case_globals)]
const fake_push: &str = r#"echo "copying $SF_KEY"
store="$SF_ROOT/store"
[ -d "$store" ] || { echo "there is no store" >&2; exit 10; }
mkdir -p "$store/$SF_KEY" && cp -Rf ./. "$store/$SF_KEY/" || exit 1
[ ! -e unreadable ] || exit 3"#;

#[allow(non_upper_case_globals)]
const fake_list: &str = r#"[ -d "$SF_ROOT/store" ] || { echo "there is no store" >&2; exit 10; }
for dir in "$SF_ROOT"/store/*/; do
	[ ! -d "$dir" ] || printf '%s\t2026-12-20T00:00:00Z\n' "$(basename "$dir")"
done"#;

fn set_backup_commands(sandbox: &Sandbox, push: &str, list: Option<&str>) {
	let config = std::fs::read_to_string(sandbox.config_path()).unwrap();
	let list = list.map_or(String::new(), |list| format!("list = {:?}\n", list));
	std::fs::write(
		sandbox.config_path(), format!("{}\n[backup]\npush = {:?}\n{}", config, push, list),
	).unwrap();
}

fn sandbox_with_backups() -> Sandbox {
	let sandbox = Sandbox::new();
	let push = write_script(&sandbox, "bin/push.sh", fake_push);
	let list = write_script(&sandbox, "bin/list.sh", fake_list);
	set_backup_commands(
		&sandbox,
		&format!("'{}'", push.display()),
		Some(&format!("'{}'", list.display())),
	);
	sandbox
}

fn add_store(sandbox: &Sandbox, name: &str) -> PathBuf {
	let store = sandbox.add_drive(name).join("store");
	std::fs::create_dir(&store).unwrap();
	store
}

fn replicas_of(meta: &Path) -> String {
	read_toml(meta).get("replicas").map_or("[]".to_string(), |replicas| replicas.to_string())
}

#[test]
fn push_backs_up_every_directory_and_the_registry_last() {
	let sandbox = sandbox_with_backups();
	sandbox.import("aaaaaa", "tide tables");
	sandbox.import("bbbbbb", "star charts");
	let samsung = add_store(&sandbox, "samsung");
	let seagate = add_store(&sandbox, "seagate");
	let commits = sandbox.log().len();

	let pushed = sandbox.sf(&["push"]).succeeded();
	assert_eq!(pushed.stdout, "");
	assert!(pushed.stderr.contains("6 backups made") && pushed.stderr.contains("6 newly recorded"));
	assert!(pushed.stderr.contains("to samsung (3 of 3): sf registry"));
	assert!(samsung.join("bbbbbb/README.md").is_file());
	assert_eq!(replicas_of(&sandbox.key_file("aaaaaa")), r#"["samsung", "seagate"]"#);
	assert_eq!(sandbox.log()[..2], ["record 2 locations", "record 4 locations"]);
	let trailers = sandbox.git(&sandbox.registry(), &["log", "-1", "--format=%(trailers)"]);
	assert_eq!(trailers.trim(), "Sf-Command: push");
	let copied = seagate.join(sandbox.registry_key()).join("keys/aaaaaa.toml");
	assert_eq!(replicas_of(&copied), r#"["samsung", "seagate"]"#);

	let audited = sandbox.sf(&["audit"]).succeeded();
	assert!(audited.stderr.contains("0 missing, 0 underprotected"));
	assert!(audited.stderr.contains("samsung: 3 backed up; newest "));
	assert!(audited.stderr.contains("all clear"));

	sandbox.sf(&["push"]).succeeded();
	assert_eq!(sandbox.log().len(), commits + 2);
	sandbox.assert_registry_is_clean();
}

#[test]
fn a_failed_backup_is_not_recorded_and_does_not_stop_the_others() {
	let sandbox = sandbox_with_backups();
	std::fs::write(sandbox.import("aaaaaa", "tide tables").join("unreadable"), "").unwrap();
	sandbox.import("bbbbbb", "star charts");
	add_store(&sandbox, "samsung");

	let pushed = sandbox.sf(&["push"]).failed_with(1, "aaaaaa to samsung: exit code 3");
	assert!(pushed.stderr.contains("2 backups made"));
	assert_eq!(replicas_of(&sandbox.key_file("aaaaaa")), "[]");
	assert_eq!(replicas_of(&sandbox.key_file("bbbbbb")), r#"["samsung"]"#);

	let audited = sandbox.sf(&["audit"]).succeeded();
	assert!(audited.stderr.contains("1 not recorded yet"));
	assert!(audited.stderr.contains("0 newly recorded") && audited.stderr.contains("1 underprotected"));
}

#[test]
fn a_root_whose_backups_cannot_be_listed_is_skipped_and_taken_on_trust() {
	let sandbox = sandbox_with_backups();
	sandbox.import("aaaaaa", "tide tables");
	let samsung = add_store(&sandbox, "samsung");
	sandbox.sf(&["push"]).succeeded();
	std::fs::rename(&samsung, samsung.with_file_name("elsewhere")).unwrap();
	add_store(&sandbox, "seagate");

	let pushed = sandbox.sf(&["push"]).failed_with(1, "samsung was skipped");
	assert_eq!(pushed.stderr.matches("there is no store").count(), 1);
	assert!(pushed.stderr.contains("2 backups made"));

	let audited = sandbox.sf(&["audit"]).succeeded();
	assert!(audited.stderr.contains("(taken on trust):\n    samsung: exit code 10"));
	assert!(audited.stderr.contains("0 missing, 0 underprotected"));
	assert!(!audited.stderr.contains("all clear"));
}

#[test]
fn a_backup_that_has_vanished_is_missing() {
	let sandbox = sandbox_with_backups();
	sandbox.import("aaaaaa", "tide tables");
	let samsung = add_store(&sandbox, "samsung");
	sandbox.sf(&["push"]).succeeded();
	std::fs::remove_dir_all(samsung.join("aaaaaa")).unwrap();

	let audited = sandbox.sf(&["audit"]).succeeded();
	assert!(audited.stderr.contains("aaaaaa is not on samsung"));
	assert!(audited.stderr.contains("1 missing, 1 underprotected"));
}

#[test]
fn a_backup_does_not_stand_in_for_the_primary() {
	let sandbox = sandbox_with_backups();
	let dir = sandbox.import("aaaaaa", "tide tables");
	let samsung = add_store(&sandbox, "samsung");
	add_store(&sandbox, "seagate");
	sandbox.sf(&["push"]).succeeded();
	std::fs::rename(&dir, samsung.with_file_name("aaaaaa")).unwrap();
	let text = std::fs::read_to_string(sandbox.key_file("aaaaaa")).unwrap()
		.replace("\"contents\"", "\"samsung\"")
		.replace("[\"samsung\", \"seagate\"]", "[\"seagate\"]");
	std::fs::write(sandbox.key_file("aaaaaa"), text).unwrap();
	sandbox.git(&sandbox.registry(), &["commit", "-qam", "promote by hand"]);

	let pushed = sandbox.sf(&["push", "aaaaaa"]).succeeded();
	assert!(pushed.stderr.contains("aaaaaa to seagate"));
	assert!(!pushed.stderr.contains("aaaaaa to samsung"));
	assert!(pushed.stderr.contains("aaaaaa has its primary on samsung, so not there"));
	std::fs::remove_dir_all(samsung.with_file_name("aaaaaa")).unwrap();
	let audited = sandbox.sf(&["audit"]).succeeded();
	assert!(audited.stderr.contains("aaaaaa is not on samsung"));
}

#[test]
fn push_can_be_limited_to_one_directory_and_one_root() {
	let sandbox = sandbox_with_backups();
	sandbox.import("aaaaaa", "tide tables");
	sandbox.import("bbbbbb", "star charts");
	let samsung = add_store(&sandbox, "samsung");
	let seagate = add_store(&sandbox, "seagate");

	sandbox.sf(&["push", "AAAAAA", "--root", "seagate"]).succeeded();
	assert!(seagate.join("aaaaaa").is_dir() && seagate.join(sandbox.registry_key()).is_dir());
	assert!(!seagate.join("bbbbbb").exists());
	assert_eq!(std::fs::read_dir(&samsung).unwrap().count(), 0);

	sandbox.sf(&["push", "cccccc"]).failed_with(1, "key not found: cccccc");
	sandbox.sf(&["push", "--root", "contents"]).failed_with(1, "contents is the contents root");
	sandbox.sf(&["push", "--root", "toshiba"]).failed_with(1, "no root is named toshiba");
}

#[test]
fn a_directory_that_may_not_be_the_primary_is_never_backed_up() {
	let sandbox = sandbox_with_backups();
	let dir = sandbox.import("aaaaaa", "tide tables");
	sandbox.import("bbbbbb", "star charts");
	let samsung = add_store(&sandbox, "samsung");
	std::fs::remove_dir_all(&dir).unwrap();
	std::fs::create_dir(&dir).unwrap();

	sandbox.sf(&["push"]).failed_with(1, "isn't marked as aaaaaa");
	assert!(samsung.join("bbbbbb").is_dir() && !samsung.join("aaaaaa").exists());
	std::fs::remove_dir(&dir).unwrap();
	sandbox.sf(&["push", "aaaaaa"]).failed_with(1, "aaaaaa is not on contents");
}

#[test]
fn a_directory_tagged_as_a_cache_is_refused_but_a_cache_inside_one_is_not() {
	let sandbox = sandbox_with_backups();
	let tag = "Signature: 8a477f597d28d172789f06886806bc55\n# made by a test\n";
	sandbox.import("aaaaaa", "tide tables");
	sandbox.import("bbbbbb", "star charts");
	sandbox.import("cccccc", "notes on tags");
	sandbox.write("contents/aaaaaa/CACHEDIR.TAG", tag);
	sandbox.write("contents/bbbbbb/target/CACHEDIR.TAG", tag);
	sandbox.write("contents/cccccc/CACHEDIR.TAG", "not a real tag");
	let samsung = add_store(&sandbox, "samsung");

	let pushed = sandbox.sf(&["push"]).failed_with(1, "aaaaaa is tagged as a cache");
	assert!(pushed.stderr.contains("3 backups made") && pushed.stderr.contains("1 failed"));
	assert!(!samsung.join("aaaaaa").exists());
	assert_eq!(replicas_of(&sandbox.key_file("aaaaaa")), "[]");
}

#[test]
fn a_primary_out_of_reach_is_mentioned_but_is_a_failure_only_if_named() {
	let sandbox = sandbox_with_backups();
	add_store(&sandbox, "samsung");
	let laptop = sandbox.add_drive("laptop");
	sandbox.write("volumes/laptop/aaaaaa/README.md", "# tides\n");
	sandbox.sf(&[
		"import", "aaaaaa", "--path", laptop.to_str().unwrap(),
		"--purpose", "tide tables", "--at", "2026-03-06",
	]).succeeded();
	std::fs::rename(&laptop, sandbox.root.join("unplugged")).unwrap();

	let pushed = sandbox.sf(&["push"]).succeeded();
	assert!(pushed.stderr.contains("primary not connected:\n    aaaaaa"));
	sandbox.sf(&["push", "aaaaaa"]).failed_with(1, "is not connected");
}

#[test]
fn a_command_that_copies_directories_needs_no_listing() {
	let sandbox = Sandbox::new();
	sandbox.import("aaaaaa", "tide tables");
	let samsung = sandbox.add_drive("samsung");
	sandbox.sf(&["push"]).failed_with(1, "add `push` under `[backup]`");
	set_backup_commands(
		&sandbox, r#"mkdir -p "$SF_ROOT/$SF_KEY" && cp -R ./. "$SF_ROOT/$SF_KEY/""#, None,
	);

	sandbox.sf(&["push"]).succeeded();
	assert!(samsung.join("aaaaaa/.sf").is_file());
	let audited = sandbox.sf(&["audit"]).succeeded();
	assert!(audited.stderr.contains("0 underprotected") && audited.stderr.contains("all clear"));
	std::fs::remove_dir_all(samsung.join("aaaaaa")).unwrap();
	assert!(sandbox.sf(&["audit"]).succeeded().stderr.contains("aaaaaa is not on samsung"));
}

#[test]
fn a_root_pulled_out_halfway_is_not_written_to_again() {
	let sandbox = Sandbox::new();
	sandbox.import("aaaaaa", "tide tables");
	sandbox.import("bbbbbb", "star charts");
	let samsung = sandbox.add_drive("samsung");
	set_backup_commands(
		&sandbox, r#"touch "$SF_ROOT/$SF_KEY" && rm "$SF_ROOT/.sf-root""#, None,
	);
	sandbox.sf(&["push"]).failed_with(1, "samsung was disconnected");
	assert!(samsung.join("aaaaaa").exists() && !samsung.join("bbbbbb").exists());
}

#[test]
fn listing_shows_everything_and_searching_needs_something_to_look_for() {
	let sandbox = Sandbox::new();
	sandbox.import("aaaaaa", "tide tables");
	sandbox.import("bbbbbb", "star charts");
	let listed = sandbox.sf(&["list"]).succeeded();
	for text in ["tide tables", "star charts", "sf registry"] {
		assert!(listed.stderr.contains(text), "stderr:\n{}", listed.stderr);
	}
	assert_eq!(sandbox.sf(&["ls"]).succeeded().stderr, listed.stderr);
	sandbox.sf(&["search"]).failed_with(2, "use `sf list`");
}

#[test]
fn credentials_are_only_sent_over_https() {
	let sandbox = Sandbox::new();
	let config = std::fs::read_to_string(sandbox.config_path()).unwrap();
	let search_with = |url: &str, token_url: &str| {
		std::fs::write(sandbox.config_path(), format!(
			"embedding_backend = \"openai\"\n{}\n[openai]\nurl = {:?}\noauth2_token_url = {:?}\n",
			config, url, token_url,
		)).unwrap();
		run(sandbox.command(&["search", "tides"])
			.env("SF_OAUTH2_CLIENT_ID", "id")
			.env("SF_OAUTH2_CLIENT_SECRET", "secret"))
	};
	let (plain, secure) = (sandbox.embedder.url.as_str(), "https://127.0.0.1:1");
	search_with(plain, secure).failed_with(1, "url under [openai] must use https");
	search_with(secure, plain).failed_with(1, "oauth2_token_url must use https");
	assert!(sandbox.embedded_texts().is_empty());
}

#[test]
fn a_misspelled_backup_setting_is_an_error() {
	let sandbox = Sandbox::new();
	let config = std::fs::read_to_string(sandbox.config_path()).unwrap();
	std::fs::write(sandbox.config_path(), config + "\n[backup]\nlst = \"true\"\n").unwrap();
	sandbox.sf(&["audit"]).failed_with(1, "unknown field `lst`");
}

#[test]
fn an_edit_succeeds_without_embedding_credentials() {
	let sandbox = Sandbox::new();
	sandbox.import("aaaaaa", "tide tables");
	let config = std::fs::read_to_string(sandbox.config_path()).unwrap();
	std::fs::write(
		sandbox.config_path(), format!("embedding_backend = \"openai\"\n{}", config),
	).unwrap();
	let edited = edit_with(&sandbox, "s/tide tables/sea charts/").succeeded();
	assert!(edited.stderr.contains("left for the next `sf sync`"));
	assert_eq!(read_toml(&sandbox.key_file("aaaaaa"))["purpose"].as_str(), Some("sea charts"));
}

#[test]
fn unregistered_neighbors_do_not_crowd_out_registered_ones() {
	let sandbox = Sandbox::new();
	sandbox.import("aaaaaa", "tide tables");
	sandbox.import("bbbbbb", "star charts");
	let cache = rusqlite::Connection::open(sandbox.db_path()).unwrap();
	for key in [
		"aaaaaa", "cccccc", "aaaaaa", "cccccc", "aaaaaa", "cccccc", "aaaaaa", "bbbbbb",
		"dddddd", "eeeeee", "ffffff", "dddddd", "eeeeee", "ffffff", "dddddd", "eeeeee",
	] {
		cache.execute("INSERT INTO visits (key) VALUES (?1)", [key]).unwrap();
	}
	let listed = sandbox.sf(&["coaccess", "aaaaaa", "--number", "1"]).succeeded();
	assert!(listed.stderr.contains("1) bbbbbb"), "stderr:\n{}", listed.stderr);
}

#[test]
fn a_registry_written_by_a_later_version_still_works() {
	let sandbox = sandbox_with_backups();
	sandbox.import("aaaaaa", "tide tables");
	let text = std::fs::read_to_string(sandbox.key_file("aaaaaa")).unwrap();
	let later = format!("locked = true\n{}\n[integrity]\nmutable_days = 7\n", text);
	std::fs::write(sandbox.key_file("aaaaaa"), &later).unwrap();
	std::fs::write(sandbox.registry().join("keys/aaaaaa.manifest"), "0123abcd 9 notes.txt\n").unwrap();
	std::fs::create_dir(sandbox.registry().join("manifests")).unwrap();
	std::fs::write(sandbox.registry().join("manifests/aaaaaa"), "0123abcd 9 notes.txt\n").unwrap();
	sandbox.git(&sandbox.registry(), &["add", "-A"]);
	sandbox.git(&sandbox.registry(), &["commit", "-qm", "lock aaaaaa"]);

	add_store(&sandbox, "samsung");
	assert!(sandbox.sf(&["sync"]).succeeded().stderr.contains("0 errors"));
	sandbox.sf(&["push"]).succeeded();
	assert!(sandbox.sf(&["audit"]).succeeded().stderr.contains("all clear"));
	assert!(sandbox.sf(&["validate"]).succeeded().stderr.contains("preserved as written: integrity, locked"));
	edit_with(&sandbox, "s/tide tables/star charts/").succeeded();

	let meta = read_toml(&sandbox.key_file("aaaaaa"));
	assert_eq!(meta["replicas"][0].as_str(), Some("samsung"));
	assert_eq!(meta["locked"].as_bool(), Some(true));
	assert_eq!(meta["integrity"]["mutable_days"].as_integer(), Some(7));
	sandbox.assert_registry_is_clean();
}

#[test]
fn spaces_around_tags_do_not_matter_when_searching() {
	let sandbox = Sandbox::new();
	sandbox.sf(&["new", "--purpose", "tide tables", "--tags", "sea, moon"]).succeeded();
	assert!(sandbox.sf(&["search", "--tags", "sun, moon"]).succeeded().stderr.contains("tide tables"));
}

#[test]
fn the_version_is_printed() {
	let printed = Sandbox::without_registry().sf(&["--version"]).succeeded();
	assert_eq!(printed.stdout, format!("sf {}\n", env!("CARGO_PKG_VERSION")));
}

fn in_bash(sandbox: &Sandbox, program: &Path, script: &str) -> Outcome {
	let path = format!("{}:{}", program.parent().unwrap().display(), std::env::var("PATH").unwrap());
	let function = Path::new(env!("CARGO_MANIFEST_DIR")).join("shell/sf.sh");
	run(
		Command::new("bash").arg("-c").arg(format!("source '{}'; {}", function.display(), script))
			.env("PATH", path)
			.env("SF_CONFIG", sandbox.config_path())
			.stdin(Stdio::null()),
	)
}

#[test]
fn the_shell_function_only_changes_to_directories() {
	let sandbox = Sandbox::new();
	let program = Path::new(env!("CARGO_BIN_EXE_sf"));
	assert!(in_bash(&sandbox, program, "sf list --help").succeeded().stdout.contains("Usage: sf list"));
	in_bash(&sandbox, program, "sf search").failed_with(2, "search needs a query or a filter");

	let picked = sandbox.contents();
	let program = write_script(&sandbox, "bin/sf", &format!("echo '{}'", picked.display()));
	let moved = in_bash(&sandbox, &program, "sf list && pwd").succeeded();
	assert_eq!(moved.stdout.trim(), picked.to_str().unwrap());
}
