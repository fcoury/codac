use crate::auth::AccountSummary;
use crate::auth::AuthDotJsonCompat;
use crate::auth::summary_display;
use anyhow::Context;
use anyhow::Result;
use chrono::DateTime;
use chrono::Utc;
use fs2::FileExt;
use serde::Deserialize;
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs;
use std::fs::File;
use std::fs::OpenOptions;
use std::path::Path;
use std::path::PathBuf;

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

#[derive(Debug, Serialize, Deserialize)]
pub struct AccountStoreV1 {
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_selected_alias: Option<String>,
    #[serde(default)]
    pub profiles: BTreeMap<String, StoredProfile>,
}

impl Default for AccountStoreV1 {
    fn default() -> Self {
        Self {
            version: 1,
            last_selected_alias: None,
            profiles: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredProfile {
    pub alias: String,
    pub metadata: ProfileMetadata,
    pub auth: AuthDotJsonCompat,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileMetadata {
    pub email: Option<String>,
    pub workspace_id: Option<String>,
    pub plan: Option<String>,
    pub captured_at: DateTime<Utc>,
    pub last_synced_at: DateTime<Utc>,
    pub source: ProfileSource,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileSource {
    Login,
    ImportCurrent,
    Recovery,
}

pub struct StoreLock {
    file: File,
}

impl StoreLock {
    pub fn acquire(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }
        let mut options = OpenOptions::new();
        options.create(true).read(true).write(true);
        #[cfg(unix)]
        {
            options.mode(0o600);
        }
        let file = options
            .open(path)
            .with_context(|| format!("failed to open {}", path.display()))?;
        file.lock_exclusive()
            .with_context(|| format!("failed to lock {}", path.display()))?;
        Ok(Self { file })
    }
}

impl Drop for StoreLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

pub fn load_store(path: &Path) -> Result<AccountStoreV1> {
    match fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str(&raw)
            .with_context(|| format!("failed to parse {}", path.display())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(AccountStoreV1::default()),
        Err(err) => Err(err).with_context(|| format!("failed to read {}", path.display())),
    }
}

pub fn save_store(path: &Path, store: &AccountStoreV1) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let serialized = serde_json::to_string_pretty(store).context("failed to serialize store")?;
    let tmp_path = tmp_path(path);
    let mut options = OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        options.mode(0o600);
    }
    let mut file = options
        .open(&tmp_path)
        .with_context(|| format!("failed to open {}", tmp_path.display()))?;
    use std::io::Write;
    file.write_all(serialized.as_bytes())
        .with_context(|| format!("failed to write {}", tmp_path.display()))?;
    file.flush()
        .with_context(|| format!("failed to flush {}", tmp_path.display()))?;
    drop(file);
    fs::rename(&tmp_path, path).with_context(|| {
        format!(
            "failed to move {} into {}",
            tmp_path.display(),
            path.display()
        )
    })?;
    Ok(())
}

pub fn profile_from_auth(
    alias: String,
    auth: AuthDotJsonCompat,
    source: ProfileSource,
    captured_at: DateTime<Utc>,
) -> Result<StoredProfile> {
    let summary = auth.summary()?;
    Ok(StoredProfile {
        alias,
        metadata: ProfileMetadata {
            email: summary.email,
            workspace_id: summary.workspace_id,
            plan: summary.plan,
            captured_at,
            last_synced_at: captured_at,
            source,
        },
        auth,
    })
}

pub fn update_profile_from_auth(
    profile: &mut StoredProfile,
    auth: AuthDotJsonCompat,
    timestamp: DateTime<Utc>,
) -> Result<()> {
    let summary = auth.summary()?;
    profile.metadata.email = summary.email;
    profile.metadata.workspace_id = summary.workspace_id;
    profile.metadata.plan = summary.plan;
    profile.metadata.last_synced_at = timestamp;
    profile.auth = auth;
    Ok(())
}

pub fn matching_aliases(store: &AccountStoreV1, summary: &AccountSummary) -> Vec<String> {
    store
        .profiles
        .iter()
        .filter_map(|(alias, profile)| {
            if let Some(workspace_id) = summary.workspace_id.as_deref()
                && profile.metadata.workspace_id.as_deref() == Some(workspace_id)
            {
                return Some(alias.clone());
            }

            if summary.workspace_id.is_none()
                && summary.email.is_some()
                && profile.metadata.email == summary.email
            {
                return Some(alias.clone());
            }

            None
        })
        .collect()
}

pub fn allocate_recovery_alias(store: &AccountStoreV1, timestamp: DateTime<Utc>) -> String {
    let base = format!("recovery-{}", timestamp.format("%Y%m%d-%H%M%S"));
    if !store.profiles.contains_key(&base) {
        return base;
    }

    for index in 1.. {
        let alias = format!("{base}-{index}");
        if !store.profiles.contains_key(&alias) {
            return alias;
        }
    }

    unreachable!("infinite iterator should return an alias")
}

pub fn render_profile_line(
    alias: &str,
    profile: &StoredProfile,
    active: bool,
    selected: bool,
) -> String {
    let marker = match (active, selected) {
        (true, true) => "*>",
        (true, false) => " *",
        (false, true) => " >",
        (false, false) => "  ",
    };
    let summary = AccountSummary {
        email: profile.metadata.email.clone(),
        workspace_id: profile.metadata.workspace_id.clone(),
        plan: profile.metadata.plan.clone(),
    };
    format!("{marker} {alias}  {}", summary_display(&summary))
}

fn tmp_path(path: &Path) -> PathBuf {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("accounts.json");
    path.with_file_name(format!("{file_name}.tmp"))
}
