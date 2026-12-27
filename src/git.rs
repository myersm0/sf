use std::path::Path;
use std::process::Command;

// git exports these to hooks, where they would redirect our calls to another repository
#[allow(non_upper_case_globals)]
const inherited_locations: [&str; 5] = [
	"GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR", "GIT_OBJECT_DIRECTORY",
];

pub fn command(dir: &Path) -> Command {
	let mut command = Command::new("git");
	command.arg("-C").arg(dir);
	for name in inherited_locations {
		command.env_remove(name);
	}
	command
}

pub fn run(dir: &Path, args: &[&str]) -> Result<(), Box<dyn std::error::Error>> {
	// sf's own stdout is for paths that a shell captures
	let status = command(dir).args(args).stdout(std::io::stderr()).status()
		.map_err(|error| format!("could not run git: {}", error))?;
	if !status.success() {
		return Err(format!("git {} failed in {}", args[0], dir.display()).into());
	}
	Ok(())
}

pub fn read(dir: &Path, args: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
	let output = command(dir).args(args).output()
		.map_err(|error| format!("could not run git: {}", error))?;
	if !output.status.success() {
		return Err(format!(
			"git {} failed in {}: {}",
			args[0], dir.display(), String::from_utf8_lossy(&output.stderr).trim(),
		).into());
	}
	Ok(String::from_utf8(output.stdout)?)
}
