use crate::registry::Registry;
use crate::roots::Locator;

fn describe_root(locator: &Locator, name: &str) -> String {
	match (locator.roots.get(name), locator.connected().get(name)) {
		(None, _) => format!("{} (unknown root)", name),
		(Some(root), _) if root.retired.is_some() => format!("{} (retired)", name),
		(Some(_), None) => format!("{} (not connected)", name),
		(Some(_), Some(_)) => name.to_string(),
	}
}

pub fn run(
	registry: &Registry,
	locator: &Locator,
	key: &str,
) -> Result<(), Box<dyn std::error::Error>> {
	let meta = registry.load(key)?;

	eprintln!("  key:      {}", key);
	eprintln!("  purpose:  {}", meta.purpose);
	if let Some(status) = &meta.status {
		eprintln!("  status:   {}", status);
	}
	if !meta.tags.is_empty() {
		eprintln!("  tags:     {}", meta.tags.join(", "));
	}
	eprintln!("  created:  {} by {}", meta.created.at, meta.created.by);
	if let Some(from) = &meta.created.from {
		eprintln!("  from:     {}", from);
	}
	let primary = meta.primary.as_deref()
		.map_or("none recorded".to_string(), |name| describe_root(locator, name));
	let replicas: Vec<String> = meta.replicas.iter()
		.map(|name| describe_root(locator, name))
		.collect();
	eprintln!("  primary:  {}", primary);
	eprintln!("  replicas: {}", if replicas.is_empty() { "none".to_string() } else { replicas.join(", ") });
	if let Some(path) = locator.find_key(key) {
		eprintln!("  path:     {}", path.display());
	}

	Ok(())
}
