use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::keys;

#[derive(Debug, Clone, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum EmbeddingBackend {
	#[default]
	Ollama,
	#[serde(alias = "openai")]
	OpenAi,
}

impl EmbeddingBackend {
	pub fn name(&self) -> &'static str {
		match self {
			Self::Ollama => "ollama",
			Self::OpenAi => "openai",
		}
	}
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct OpenAiConfig {
	pub url: String,
	pub oauth2_token_url: String,
	pub oauth2_scope: String,
	pub timeout_seconds: u64,
}

impl Default for OpenAiConfig {
	fn default() -> Self {
		Self {
			url: String::new(),
			oauth2_token_url: String::new(),
			oauth2_scope: String::new(),
			timeout_seconds: 120,
		}
	}
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BackupConfig {
	pub push: Option<String>,
	pub list: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct AppConfig {
	pub contents_path: PathBuf,
	pub registry: Option<String>,
	pub db_path: PathBuf,
	pub embedding_backend: EmbeddingBackend,
	pub ollama_url: String,
	pub ollama_timeout_seconds: u64,
	pub embedding_model: String,
	pub coaccess_window: usize,
	pub max_embed_chars: usize,
	pub min_similarity: f32,
	pub max_search_results: usize,
	pub warn_no_docs: bool,
	#[serde(alias = "default_author")]
	pub created_by: String,
	pub volume_paths: Vec<PathBuf>,
	pub openai: OpenAiConfig,
	pub backup: BackupConfig,
}

impl Default for AppConfig {
	fn default() -> Self {
		let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
		let data_dir = dirs::data_dir()
			.unwrap_or_else(|| home.join(".local").join("share"));
		Self {
			contents_path: home.join("contents"),
			registry: None,
			db_path: data_dir.join("sf").join("sf.db"),
			embedding_backend: EmbeddingBackend::default(),
			ollama_url: "http://localhost:11434".to_string(),
			ollama_timeout_seconds: 120,
			embedding_model: "qwen3-embedding".to_string(),
			coaccess_window: 3,
			max_embed_chars: 6000,
			min_similarity: 0.5,
			max_search_results: 15,
			warn_no_docs: true,
			created_by: String::new(),
			volume_paths: default_volume_paths(),
			openai: OpenAiConfig::default(),
			backup: BackupConfig::default(),
		}
	}
}

fn default_volume_paths() -> Vec<PathBuf> {
	let user = std::env::var("USER").unwrap_or_default();
	["/Volumes", "/mnt"].iter().map(PathBuf::from)
		.chain(["/media", "/run/media"].iter().map(|path| Path::new(path).join(&user)))
		.collect()
}

pub fn expand_tilde(path: &Path) -> PathBuf {
	let Some(text) = path.to_str() else {
		return path.to_path_buf();
	};
	let Some(home) = dirs::home_dir() else {
		return path.to_path_buf();
	};
	if text == "~" {
		return home;
	}
	if let Some(rest) = text.strip_prefix("~/") {
		return home.join(rest);
	}
	path.to_path_buf()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn configured_creator_wins_over_the_environment() {
		let mut config = AppConfig::default();
		config.created_by = "myersm0".to_string();
		assert_eq!(config.resolve_creator().as_deref(), Some("myersm0"));
	}
}

impl AppConfig {
	fn default_path() -> PathBuf {
		dirs::config_dir()
			.unwrap_or_else(|| PathBuf::from("."))
			.join("sf")
			.join("config.toml")
	}

	fn named_path() -> Result<Option<PathBuf>, Box<dyn std::error::Error>> {
		match std::env::var_os("SF_CONFIG") {
			None => Ok(None),
			Some(name) if name.is_empty() => {
				Err("SF_CONFIG is set but empty; unset it to use the default config".into())
			}
			Some(name) => Ok(Some(expand_tilde(Path::new(&name)))),
		}
	}

	pub fn path() -> Result<PathBuf, Box<dyn std::error::Error>> {
		Ok(Self::named_path()?.unwrap_or_else(Self::default_path))
	}

	pub fn registry_path(&self) -> Result<PathBuf, Box<dyn std::error::Error>> {
		let Some(key) = &self.registry else {
			return Err(format!(
				"no registry is set; run `sf init` to start one, or set `registry` in {} to the key of an existing one",
				Self::path()?.display(),
			).into());
		};
		Ok(self.contents_path.join(key))
	}

	pub fn set_registry(key: &str) -> Result<(), Box<dyn std::error::Error>> {
		let path = Self::path()?;
		let text = match std::fs::read_to_string(&path) {
			Ok(text) => text,
			Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
			Err(error) => return Err(error.into()),
		};
		let mut document: toml_edit::DocumentMut = text.parse()?;
		document["registry"] = toml_edit::value(key);
		if let Some(parent) = path.parent() {
			std::fs::create_dir_all(parent)?;
		}
		std::fs::write(path, document.to_string())?;
		Ok(())
	}

	pub fn resolve_creator(&self) -> Option<String> {
		if !self.created_by.is_empty() {
			return Some(self.created_by.clone());
		}
		std::env::var("USER").ok().filter(|user| !user.is_empty())
	}

	pub fn load() -> Result<Self, Box<dyn std::error::Error>> {
		let is_named = Self::named_path()?.is_some();
		let path = Self::path()?;
		let mut config = match std::fs::read_to_string(&path) {
			Ok(contents) => toml::from_str::<Self>(&contents).map_err(|error| {
				format!("failed to parse {}: {}", path.display(), error)
			})?,
			Err(error) if error.kind() == std::io::ErrorKind::NotFound && !is_named => {
				Self::default()
			}
			Err(error) if is_named => {
				return Err(format!(
					"failed to read {} (named by SF_CONFIG): {}", path.display(), error,
				).into());
			}
			Err(error) => {
				return Err(format!("failed to read {}: {}", path.display(), error).into());
			}
		};
		config.contents_path = expand_tilde(&config.contents_path);
		if let Some(name) = &config.registry {
			let key = keys::parse(name)
				.map_err(|error| format!("registry in {}: {}", path.display(), error))?;
			config.registry = Some(key);
		}
		config.db_path = expand_tilde(&config.db_path);
		config.volume_paths = config.volume_paths.iter()
			.map(|path| expand_tilde(path))
			.collect();
		Ok(config)
	}
}
