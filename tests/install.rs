use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

#[allow(non_upper_case_globals)]
const fake_curl: &str = "#!/bin/sh\ncp \"$RELEASE/$(basename \"$2\")\" \"$4\"\n";

struct Sandbox(PathBuf);

impl Sandbox {
	fn new(name: &str) -> Self {
		let root = std::env::temp_dir().join(format!("sf_install_{}_{}", std::process::id(), name));
		std::fs::create_dir_all(root.join("bin")).unwrap();
		std::fs::create_dir_all(root.join("release")).unwrap();
		let sandbox = Self(root);
		sandbox.write_program("bin/curl", fake_curl);
		sandbox.write_program("bin/uname", "#!/bin/sh\n[ \"$1\" = -s ] && echo Linux || echo x86_64\n");
		sandbox.write_program("release/sf-linux-x86_64", "the program\n");
		sandbox.shell("cd release && tar czf sf-linux-x86_64.tar.gz sf-linux-x86_64");
		sandbox
	}

	fn write_program(&self, path: &str, text: &str) {
		let path = self.0.join(path);
		std::fs::write(&path, text).unwrap();
		std::fs::set_permissions(&path, PermissionsExt::from_mode(0o755)).unwrap();
	}

	fn shell(&self, script: &str) {
		let status = Command::new("sh").arg("-c").arg(script).current_dir(&self.0).status().unwrap();
		assert!(status.success());
	}

	fn publish_checksums(&self) {
		self.shell(
			"cd release && { sha256sum *.tar.gz || shasum -a 256 *.tar.gz; } > SHA256SUMS 2>/dev/null",
		);
	}

	fn install(&self) -> Output {
		let path = format!("{}:{}", self.0.join("bin").display(), std::env::var("PATH").unwrap());
		Command::new("sh")
			.arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("install.sh"))
			.env("HOME", &self.0)
			.env("RELEASE", self.0.join("release"))
			.env("PATH", path)
			.output().unwrap()
	}

	fn is_installed(&self) -> bool {
		self.0.join(".local/bin/sf").exists()
	}
}

impl Drop for Sandbox {
	fn drop(&mut self) {
		let _ = std::fs::remove_dir_all(&self.0);
	}
}

#[test]
fn a_download_that_matches_its_checksum_is_installed() {
	let sandbox = Sandbox::new("sound");
	sandbox.publish_checksums();
	let output = sandbox.install();
	assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
	assert!(sandbox.is_installed());
}

#[test]
fn a_download_that_was_altered_is_refused() {
	let sandbox = Sandbox::new("altered");
	sandbox.publish_checksums();
	sandbox.shell("cp release/sf-linux-x86_64 release/sf-linux-x86_64.tar.gz");
	let output = sandbox.install();
	assert_eq!(output.status.code(), Some(1));
	assert!(String::from_utf8_lossy(&output.stderr).contains("is not the published one"));
	assert!(!sandbox.is_installed());
}

#[test]
fn a_release_that_lists_no_checksum_is_refused() {
	let sandbox = Sandbox::new("unlisted");
	assert!(!sandbox.install().status.success());
	sandbox.shell("echo 0123abcd  sf-other.tar.gz > release/SHA256SUMS");
	assert!(!sandbox.install().status.success());
	assert!(!sandbox.is_installed());
}

#[test]
fn an_upgrade_replaces_the_program_rather_than_overwriting_it() {
	let sandbox = Sandbox::new("upgrade");
	sandbox.publish_checksums();
	sandbox.shell("mkdir -p .local/bin && echo old > .local/bin/sf && ln .local/bin/sf previous");
	assert!(sandbox.install().status.success());
	let read = |path: &str| std::fs::read_to_string(sandbox.0.join(path)).unwrap();
	assert_eq!(read(".local/bin/sf"), "the program\n");
	assert_eq!(read("previous"), "old\n");
}
