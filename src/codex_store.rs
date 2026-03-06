use crate::auth::AuthDotJsonCompat;
use crate::codex_config::ActiveStoreMode;
use anyhow::Context;
use anyhow::Result;
use keyring::Entry;
use sha2::Digest;
use sha2::Sha256;
use std::fs;
use std::fs::OpenOptions;
use std::path::Path;
use std::path::PathBuf;

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

const KEYRING_SERVICE: &str = "Codex Auth";

pub trait KeyringBackend: std::fmt::Debug + Send + Sync {
    fn load(&self, service: &str, account: &str) -> Result<Option<String>>;
    fn save(&self, service: &str, account: &str, value: &str) -> Result<()>;
    fn delete(&self, service: &str, account: &str) -> Result<bool>;
}

#[derive(Debug, Default)]
pub struct DefaultKeyringBackend;

impl KeyringBackend for DefaultKeyringBackend {
    fn load(&self, service: &str, account: &str) -> Result<Option<String>> {
        let entry = Entry::new(service, account).context("failed to create keyring entry")?;
        match entry.get_password() {
            Ok(value) => Ok(Some(value)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(err).context("failed to read keyring entry"),
        }
    }

    fn save(&self, service: &str, account: &str, value: &str) -> Result<()> {
        let entry = Entry::new(service, account).context("failed to create keyring entry")?;
        entry
            .set_password(value)
            .context("failed to write keyring entry")
    }

    fn delete(&self, service: &str, account: &str) -> Result<bool> {
        let entry = Entry::new(service, account).context("failed to create keyring entry")?;
        match entry.delete_credential() {
            Ok(()) => Ok(true),
            Err(keyring::Error::NoEntry) => Ok(false),
            Err(err) => Err(err).context("failed to delete keyring entry"),
        }
    }
}

#[derive(Debug)]
pub struct CodexStore<B: KeyringBackend> {
    keyring: B,
}

impl Default for CodexStore<DefaultKeyringBackend> {
    fn default() -> Self {
        Self {
            keyring: DefaultKeyringBackend,
        }
    }
}

impl<B: KeyringBackend> CodexStore<B> {
    pub fn new(keyring: B) -> Self {
        Self { keyring }
    }

    pub fn load(
        &self,
        codex_home: &Path,
        mode: ActiveStoreMode,
    ) -> Result<Option<AuthDotJsonCompat>> {
        match mode {
            ActiveStoreMode::File => self.load_file(codex_home),
            ActiveStoreMode::Keyring => self.load_keyring(codex_home),
            ActiveStoreMode::Auto => match self.load_keyring(codex_home) {
                Ok(Some(auth)) => Ok(Some(auth)),
                Ok(None) => self.load_file(codex_home),
                Err(_) => self.load_file(codex_home),
            },
        }
    }

    pub fn save(
        &self,
        codex_home: &Path,
        mode: ActiveStoreMode,
        auth: &AuthDotJsonCompat,
    ) -> Result<()> {
        match mode {
            ActiveStoreMode::File => self.save_file(codex_home, auth),
            ActiveStoreMode::Keyring => self.save_keyring(codex_home, auth),
            ActiveStoreMode::Auto => match self.save_keyring(codex_home, auth) {
                Ok(()) => Ok(()),
                Err(_) => self.save_file(codex_home, auth),
            },
        }
    }

    pub fn auth_path(codex_home: &Path) -> PathBuf {
        codex_home.join("auth.json")
    }

    fn load_file(&self, codex_home: &Path) -> Result<Option<AuthDotJsonCompat>> {
        let auth_path = Self::auth_path(codex_home);
        match fs::read_to_string(&auth_path) {
            Ok(raw) => serde_json::from_str(&raw)
                .with_context(|| format!("failed to parse {}", auth_path.display()))
                .map(Some),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err).with_context(|| format!("failed to read {}", auth_path.display())),
        }
    }

    fn save_file(&self, codex_home: &Path, auth: &AuthDotJsonCompat) -> Result<()> {
        let auth_path = Self::auth_path(codex_home);
        if let Some(parent) = auth_path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }
        let serialized = serde_json::to_string_pretty(auth).context("failed to serialize auth")?;
        let tmp_path = auth_path.with_extension("json.tmp");
        let mut options = OpenOptions::new();
        options.create(true).truncate(true).write(true);
        #[cfg(unix)]
        {
            options.mode(0o600);
        }
        let mut tmp_file = options
            .open(&tmp_path)
            .with_context(|| format!("failed to open {}", tmp_path.display()))?;
        use std::io::Write;
        tmp_file
            .write_all(serialized.as_bytes())
            .with_context(|| format!("failed to write {}", tmp_path.display()))?;
        tmp_file
            .flush()
            .with_context(|| format!("failed to flush {}", tmp_path.display()))?;
        drop(tmp_file);
        fs::rename(&tmp_path, &auth_path).with_context(|| {
            format!(
                "failed to move {} into {}",
                tmp_path.display(),
                auth_path.display()
            )
        })?;
        Ok(())
    }

    fn load_keyring(&self, codex_home: &Path) -> Result<Option<AuthDotJsonCompat>> {
        let account = compute_store_key(codex_home)?;
        match self.keyring.load(KEYRING_SERVICE, &account)? {
            Some(serialized) => serde_json::from_str(&serialized)
                .context("failed to deserialize auth from keyring")
                .map(Some),
            None => Ok(None),
        }
    }

    fn save_keyring(&self, codex_home: &Path, auth: &AuthDotJsonCompat) -> Result<()> {
        let account = compute_store_key(codex_home)?;
        let serialized = serde_json::to_string(auth).context("failed to serialize auth")?;
        self.keyring
            .save(KEYRING_SERVICE, &account, &serialized)
            .context("failed to save auth into keyring")?;

        let auth_path = Self::auth_path(codex_home);
        if let Err(err) = fs::remove_file(&auth_path)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            return Err(err).with_context(|| format!("failed to remove {}", auth_path.display()));
        }
        Ok(())
    }
}

fn compute_store_key(codex_home: &Path) -> Result<String> {
    let canonical = codex_home
        .canonicalize()
        .unwrap_or_else(|_| codex_home.to_path_buf());
    let mut hasher = Sha256::new();
    hasher.update(canonical.to_string_lossy().as_bytes());
    let digest = hasher.finalize();
    let hex = format!("{digest:x}");
    let truncated = &hex[..16];
    Ok(format!("cli|{truncated}"))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::sync::Mutex;
    use tempfile::tempdir;

    #[derive(Debug, Default, Clone)]
    pub struct MockKeyringBackend {
        entries: Arc<Mutex<HashMap<String, String>>>,
    }

    impl MockKeyringBackend {
        fn key(service: &str, account: &str) -> String {
            format!("{service}:{account}")
        }
    }

    impl KeyringBackend for MockKeyringBackend {
        fn load(&self, service: &str, account: &str) -> Result<Option<String>> {
            Ok(self
                .entries
                .lock()
                .expect("lock")
                .get(&Self::key(service, account))
                .cloned())
        }

        fn save(&self, service: &str, account: &str, value: &str) -> Result<()> {
            self.entries
                .lock()
                .expect("lock")
                .insert(Self::key(service, account), value.to_string());
            Ok(())
        }

        fn delete(&self, service: &str, account: &str) -> Result<bool> {
            Ok(self
                .entries
                .lock()
                .expect("lock")
                .remove(&Self::key(service, account))
                .is_some())
        }
    }

    #[test]
    fn save_file_round_trips_auth() {
        let dir = tempdir().expect("tempdir");
        let store = CodexStore::new(MockKeyringBackend::default());
        let auth = AuthDotJsonCompat {
            auth_mode: Some(crate::auth::AuthModeCompat::Chatgpt),
            openai_api_key: None,
            tokens: None,
            last_refresh: None,
        };

        store
            .save(dir.path(), ActiveStoreMode::File, &auth)
            .expect("save");
        let loaded = store.load(dir.path(), ActiveStoreMode::File).expect("load");
        assert_eq!(loaded, Some(auth));
    }
}
