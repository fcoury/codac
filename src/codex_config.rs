use anyhow::Context;
use anyhow::Result;
use directories::ProjectDirs;
use serde::Serialize;
use std::fs;
use std::path::PathBuf;
use toml::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveStoreMode {
    File,
    Keyring,
    Auto,
}

impl ActiveStoreMode {
    pub fn from_str(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "file" => Some(Self::File),
            "keyring" => Some(Self::Keyring),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CodexContext {
    pub home: PathBuf,
    pub store_mode: ActiveStoreMode,
    pub forced_workspace_id: Option<String>,
    pub forced_login_method: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct StagingConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forced_chatgpt_workspace_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forced_login_method: Option<String>,
    pub cli_auth_credentials_store: String,
}

pub fn resolve_codex_home(override_path: Option<PathBuf>) -> Result<PathBuf> {
    match override_path {
        Some(path) => canonicalize_existing_dir(path),
        None => {
            let codex_home_env = std::env::var("CODEX_HOME")
                .ok()
                .filter(|value| !value.is_empty());
            match codex_home_env {
                Some(path) => canonicalize_existing_dir(PathBuf::from(path)),
                None => {
                    let home = std::env::var("HOME").context("could not resolve HOME")?;
                    Ok(PathBuf::from(home).join(".codex"))
                }
            }
        }
    }
}

pub fn load_codex_context(override_path: Option<PathBuf>) -> Result<CodexContext> {
    let home = resolve_codex_home(override_path)?;
    let config_path = home.join("config.toml");

    let mut store_mode = ActiveStoreMode::File;
    let mut forced_workspace_id = None;
    let mut forced_login_method = None;

    if config_path.is_file() {
        let raw = fs::read_to_string(&config_path)
            .with_context(|| format!("failed to read {}", config_path.display()))?;
        let value: Value = toml::from_str(&raw)
            .with_context(|| format!("failed to parse {}", config_path.display()))?;
        let table = value.as_table().cloned().unwrap_or_default();

        if let Some(store) = table
            .get("cli_auth_credentials_store")
            .and_then(Value::as_str)
            .and_then(ActiveStoreMode::from_str)
        {
            store_mode = store;
        }

        forced_workspace_id = table
            .get("forced_chatgpt_workspace_id")
            .and_then(Value::as_str)
            .map(str::to_string);
        forced_login_method = table
            .get("forced_login_method")
            .and_then(Value::as_str)
            .map(str::to_string);
    }

    Ok(CodexContext {
        home,
        store_mode,
        forced_workspace_id,
        forced_login_method,
    })
}

pub fn app_store_path() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("CODEX_ACCOUNTS_STORE_PATH") {
        return Ok(PathBuf::from(path));
    }
    let dirs = ProjectDirs::from("dev", "local", "codac")
        .context("failed to determine application config directory")?;
    Ok(dirs.config_dir().join("accounts.json"))
}

pub fn app_lock_path() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("CODEX_ACCOUNTS_LOCK_PATH") {
        return Ok(PathBuf::from(path));
    }
    let dirs = ProjectDirs::from("dev", "local", "codac")
        .context("failed to determine application config directory")?;
    Ok(dirs.config_dir().join("accounts.lock"))
}

fn canonicalize_existing_dir(path: PathBuf) -> Result<PathBuf> {
    let metadata = fs::metadata(&path)
        .with_context(|| format!("failed to read CODEX_HOME {}", path.display()))?;
    if !metadata.is_dir() {
        anyhow::bail!("CODEX_HOME {} is not a directory", path.display());
    }
    path.canonicalize()
        .with_context(|| format!("failed to canonicalize {}", path.display()))
}
