use crate::auth::auths_match_identity;
use crate::auth::summary_display;
use crate::cli::Cli;
use crate::cli::Command;
use crate::cli::ImportCurrentArgs;
use crate::cli::LoginArgs;
use crate::cli::RemoveArgs;
use crate::cli::RunArgs;
use crate::cli::UseArgs;
use crate::codex_config::CodexContext;
use crate::codex_config::StagingConfig;
use crate::codex_config::app_lock_path;
use crate::codex_config::app_store_path;
use crate::codex_config::load_codex_context;
use crate::codex_store::CodexStore;
use crate::store::ProfileSource;
use crate::store::StoreLock;
use crate::store::allocate_recovery_alias;
use crate::store::load_store;
use crate::store::matching_aliases;
use crate::store::profile_from_auth;
use crate::store::render_profile_line;
use crate::store::save_store;
use crate::store::update_profile_from_auth;
use anyhow::Context;
use anyhow::Result;
use chrono::Utc;
use std::fs;
use std::path::Path;
use std::process::Command as ProcessCommand;
use tempfile::tempdir;

pub fn run(cli: Cli) -> Result<()> {
    let codex = CodexStore::default();
    let codex_context = load_codex_context(cli.codex_home)?;
    let store_path = app_store_path()?;
    let lock_path = app_lock_path()?;

    match cli.command {
        Command::Login(args) => {
            let _lock = StoreLock::acquire(&lock_path)?;
            login_command(&cli.codex_bin, &codex, &codex_context, &store_path, args)
        }
        Command::ImportCurrent(args) => {
            let _lock = StoreLock::acquire(&lock_path)?;
            import_current_command(&codex, &codex_context, &store_path, args)
        }
        Command::List => list_command(&codex, &codex_context, &store_path),
        Command::Current => current_command(&codex, &codex_context, &store_path),
        Command::Use(args) => {
            let _lock = StoreLock::acquire(&lock_path)?;
            use_command(&codex, &codex_context, &store_path, args)
        }
        Command::Run(args) => {
            let _lock = StoreLock::acquire(&lock_path)?;
            run_command(&cli.codex_bin, &codex, &codex_context, &store_path, args)
        }
        Command::Remove(args) => {
            let _lock = StoreLock::acquire(&lock_path)?;
            remove_command(&store_path, args)
        }
    }
}

fn login_command(
    codex_bin: &str,
    codex: &CodexStore<impl crate::codex_store::KeyringBackend>,
    codex_context: &CodexContext,
    store_path: &Path,
    args: LoginArgs,
) -> Result<()> {
    let alias = args.alias;
    let timestamp = Utc::now();
    let tempdir = tempdir().context("failed to create staging directory")?;
    write_staging_config(tempdir.path(), codex_context)?;

    let mut command = ProcessCommand::new(codex_bin);
    command.env("CODEX_HOME", tempdir.path());
    command.arg("login");
    if args.device_auth {
        command.arg("--device-auth");
    }

    let status = command
        .status()
        .with_context(|| format!("failed to launch {codex_bin} login"))?;
    if !status.success() {
        anyhow::bail!("{codex_bin} login failed with status {status}");
    }

    let staged_auth = codex
        .load(tempdir.path(), crate::codex_config::ActiveStoreMode::File)?
        .context("staged login did not produce auth")?;

    let mut store = load_store(store_path)?;
    let profile = profile_from_auth(alias.clone(), staged_auth, ProfileSource::Login, timestamp)?;
    store.profiles.insert(alias.clone(), profile);
    save_store(store_path, &store)?;

    println!("Archived login as '{alias}'.");

    if args.activate {
        switch_to_alias(codex, codex_context, store_path, alias, false)?;
    }

    Ok(())
}

fn import_current_command(
    codex: &CodexStore<impl crate::codex_store::KeyringBackend>,
    codex_context: &CodexContext,
    store_path: &Path,
    args: ImportCurrentArgs,
) -> Result<()> {
    let auth = codex
        .load(&codex_context.home, codex_context.store_mode)?
        .context("no active Codex auth found to import")?;
    let timestamp = Utc::now();
    let profile = profile_from_auth(
        args.alias.clone(),
        auth,
        ProfileSource::ImportCurrent,
        timestamp,
    )?;

    let mut store = load_store(store_path)?;
    store.profiles.insert(args.alias.clone(), profile);
    save_store(store_path, &store)?;

    println!("Imported current Codex auth as '{}'.", args.alias);
    Ok(())
}

fn list_command(
    codex: &CodexStore<impl crate::codex_store::KeyringBackend>,
    codex_context: &CodexContext,
    store_path: &Path,
) -> Result<()> {
    let store = load_store(store_path)?;
    let active_alias = current_matching_alias(codex, codex_context, &store)?;

    if store.profiles.is_empty() {
        println!("No archived accounts.");
        return Ok(());
    }

    for (alias, profile) in &store.profiles {
        let active = active_alias.as_deref() == Some(alias.as_str());
        let selected = store.last_selected_alias.as_deref() == Some(alias.as_str());
        println!("{}", render_profile_line(alias, profile, active, selected));
    }

    Ok(())
}

fn current_command(
    codex: &CodexStore<impl crate::codex_store::KeyringBackend>,
    codex_context: &CodexContext,
    store_path: &Path,
) -> Result<()> {
    let store = load_store(store_path)?;
    let Some(active_auth) = codex.load(&codex_context.home, codex_context.store_mode)? else {
        println!("No active Codex auth.");
        return Ok(());
    };
    let summary = active_auth.summary()?;
    let matched_alias = match matching_aliases(&store, &summary).as_slice() {
        [] => None,
        [alias] => Some(alias.clone()),
        aliases => anyhow::bail!(
            "active auth matches multiple archived aliases: {}",
            aliases.join(", ")
        ),
    };

    println!("Current active auth: {}", summary_display(&summary));
    if let Some(alias) = matched_alias {
        println!("Archived alias: {alias}");
    } else {
        println!("Archived alias: untracked");
    }

    Ok(())
}

fn use_command(
    codex: &CodexStore<impl crate::codex_store::KeyringBackend>,
    codex_context: &CodexContext,
    store_path: &Path,
    args: UseArgs,
) -> Result<()> {
    switch_to_alias(codex, codex_context, store_path, args.alias, true)
}

fn run_command(
    codex_bin: &str,
    codex: &CodexStore<impl crate::codex_store::KeyringBackend>,
    codex_context: &CodexContext,
    store_path: &Path,
    args: RunArgs,
) -> Result<()> {
    let alias = args.alias;
    switch_to_alias(codex, codex_context, store_path, alias.clone(), false)?;

    let status = ProcessCommand::new(codex_bin)
        .env("CODEX_HOME", &codex_context.home)
        .args(&args.codex_args)
        .status()
        .with_context(|| format!("failed to launch {codex_bin}"))?;

    let timestamp = Utc::now();
    let mut store = load_store(store_path)?;
    if let Some(active_auth) = codex.load(&codex_context.home, codex_context.store_mode)? {
        let profile = store
            .profiles
            .get_mut(&alias)
            .with_context(|| format!("profile '{alias}' disappeared during run"))?;

        if auths_match_identity(&profile.auth, &active_auth) {
            update_profile_from_auth(profile, active_auth, timestamp)?;
        } else {
            let recovery_alias = allocate_recovery_alias(&store, timestamp);
            let recovery = profile_from_auth(
                recovery_alias.clone(),
                active_auth,
                ProfileSource::Recovery,
                timestamp,
            )?;
            store.profiles.insert(recovery_alias.clone(), recovery);
            eprintln!(
                "warning: post-run auth did not match '{alias}'; saved a recovery snapshot as '{recovery_alias}'"
            );
        }
        save_store(store_path, &store)?;
    }

    if !status.success() {
        std::process::exit(status.code().unwrap_or(1));
    }

    Ok(())
}

fn remove_command(store_path: &Path, args: RemoveArgs) -> Result<()> {
    let mut store = load_store(store_path)?;
    if store.profiles.remove(&args.alias).is_none() {
        anyhow::bail!("unknown alias '{}'", args.alias);
    }
    if store.last_selected_alias.as_deref() == Some(args.alias.as_str()) {
        store.last_selected_alias = None;
    }
    save_store(store_path, &store)?;
    println!("Removed '{}'.", args.alias);
    Ok(())
}

fn switch_to_alias(
    codex: &CodexStore<impl crate::codex_store::KeyringBackend>,
    codex_context: &CodexContext,
    store_path: &Path,
    alias: String,
    print_notice: bool,
) -> Result<()> {
    let timestamp = Utc::now();
    let mut store = load_store(store_path)?;
    sync_current_active(codex, codex_context, &mut store, timestamp)?;

    let profile_auth = store
        .profiles
        .get(&alias)
        .with_context(|| format!("unknown alias '{alias}'"))?
        .auth
        .clone();

    codex.save(&codex_context.home, codex_context.store_mode, &profile_auth)?;
    store.last_selected_alias = Some(alias.clone());
    save_store(store_path, &store)?;

    if print_notice {
        println!(
            "Switched active Codex auth to '{alias}'. Restart Codex or use `codac run {alias} -- ...` for the change to take effect."
        );
    } else {
        println!("Activated '{alias}'.");
    }

    Ok(())
}

fn sync_current_active(
    codex: &CodexStore<impl crate::codex_store::KeyringBackend>,
    codex_context: &CodexContext,
    store: &mut crate::store::AccountStoreV1,
    timestamp: chrono::DateTime<Utc>,
) -> Result<()> {
    let Some(active_auth) = codex.load(&codex_context.home, codex_context.store_mode)? else {
        return Ok(());
    };

    let summary = active_auth.summary()?;
    let aliases = matching_aliases(store, &summary);
    match aliases.as_slice() {
        [] => {
            let recovery_alias = allocate_recovery_alias(store, timestamp);
            let recovery = profile_from_auth(
                recovery_alias.clone(),
                active_auth,
                ProfileSource::Recovery,
                timestamp,
            )?;
            store.profiles.insert(recovery_alias, recovery);
        }
        [alias] => {
            let profile = store
                .profiles
                .get_mut(alias)
                .with_context(|| format!("alias '{alias}' disappeared during sync"))?;
            update_profile_from_auth(profile, active_auth, timestamp)?;
        }
        many => {
            anyhow::bail!(
                "active Codex auth matches multiple archived aliases: {}",
                many.join(", ")
            );
        }
    }

    Ok(())
}

fn current_matching_alias(
    codex: &CodexStore<impl crate::codex_store::KeyringBackend>,
    codex_context: &CodexContext,
    store: &crate::store::AccountStoreV1,
) -> Result<Option<String>> {
    let Some(active_auth) = codex.load(&codex_context.home, codex_context.store_mode)? else {
        return Ok(None);
    };
    let summary = active_auth.summary()?;
    match matching_aliases(store, &summary).as_slice() {
        [] => Ok(None),
        [alias] => Ok(Some(alias.clone())),
        aliases => anyhow::bail!(
            "active auth matches multiple archived aliases: {}",
            aliases.join(", ")
        ),
    }
}

fn write_staging_config(staging_home: &Path, codex_context: &CodexContext) -> Result<()> {
    fs::create_dir_all(staging_home)
        .with_context(|| format!("failed to create {}", staging_home.display()))?;
    let config = StagingConfig {
        forced_chatgpt_workspace_id: codex_context.forced_workspace_id.clone(),
        forced_login_method: codex_context.forced_login_method.clone(),
        cli_auth_credentials_store: "file".to_string(),
    };
    let config_path = staging_home.join("config.toml");
    let serialized = toml::to_string(&config).context("failed to serialize staging config")?;
    fs::write(&config_path, serialized)
        .with_context(|| format!("failed to write {}", config_path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::AuthDotJsonCompat;
    use crate::auth::AuthModeCompat;
    use crate::auth::IdTokenInfoCompat;
    use crate::auth::TokenDataCompat;
    use crate::codex_config::ActiveStoreMode;
    use crate::codex_store::tests::MockKeyringBackend;
    use base64::Engine;
    use serde::Serialize;
    use tempfile::tempdir;

    fn fake_jwt(prefix: &str) -> String {
        #[derive(Serialize)]
        struct Header {
            alg: &'static str,
            typ: &'static str,
        }

        let header = Header {
            alg: "none",
            typ: "JWT",
        };
        let payload = serde_json::json!({
            "email": format!("{prefix}@example.com"),
            "https://api.openai.com/auth": {
                "chatgpt_plan_type": "pro",
                "chatgpt_user_id": format!("{prefix}-user"),
                "chatgpt_account_id": format!("{prefix}-workspace"),
            }
        });

        let encode = |bytes: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
        let header_b64 = encode(&serde_json::to_vec(&header).expect("serialize header"));
        let payload_b64 = encode(&serde_json::to_vec(&payload).expect("serialize payload"));
        let signature_b64 = encode(b"sig");
        format!("{header_b64}.{payload_b64}.{signature_b64}")
    }

    fn chatgpt_auth(prefix: &str) -> AuthDotJsonCompat {
        AuthDotJsonCompat {
            auth_mode: Some(AuthModeCompat::Chatgpt),
            openai_api_key: None,
            tokens: Some(TokenDataCompat {
                id_token: IdTokenInfoCompat {
                    email: Some(format!("{prefix}@example.com")),
                    chatgpt_plan_type: Some("pro".to_string()),
                    chatgpt_user_id: Some(format!("{prefix}-user")),
                    chatgpt_account_id: Some(format!("{prefix}-workspace")),
                    raw_jwt: fake_jwt(prefix),
                },
                access_token: format!("{prefix}-access"),
                refresh_token: format!("{prefix}-refresh"),
                account_id: Some(format!("{prefix}-workspace")),
            }),
            last_refresh: Some(Utc::now()),
        }
    }

    #[test]
    fn sync_current_active_updates_matching_profile() {
        let temp = tempdir().expect("tempdir");
        let codex = CodexStore::new(MockKeyringBackend::default());
        let auth = chatgpt_auth("work");
        codex
            .save(temp.path(), ActiveStoreMode::File, &auth)
            .expect("save active auth");

        let mut store = crate::store::AccountStoreV1::default();
        let mut profile = profile_from_auth(
            "work".to_string(),
            chatgpt_auth("work"),
            ProfileSource::Login,
            Utc::now(),
        )
        .expect("profile");
        profile.auth.tokens.as_mut().expect("tokens").refresh_token = "stale-refresh".to_string();
        store.profiles.insert("work".to_string(), profile);

        let context = CodexContext {
            home: temp.path().to_path_buf(),
            store_mode: ActiveStoreMode::File,
            forced_workspace_id: None,
            forced_login_method: None,
        };

        sync_current_active(&codex, &context, &mut store, Utc::now()).expect("sync");
        let updated = store.profiles.get("work").expect("profile");
        assert_eq!(
            updated.auth.tokens.as_ref().expect("tokens").refresh_token,
            "work-refresh"
        );
    }
}
