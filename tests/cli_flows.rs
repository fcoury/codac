#![cfg(unix)]

use base64::Engine;
use chrono::Utc;
use codac::app;
use codac::auth::AuthDotJsonCompat;
use codac::auth::AuthModeCompat;
use codac::auth::IdTokenInfoCompat;
use codac::auth::TokenDataCompat;
use codac::cli::Cli;
use codac::cli::Command;
use codac::cli::LoginArgs;
use codac::cli::RunArgs;
use codac::codex_config::ActiveStoreMode;
use codac::codex_store::CodexStore;
use codac::store::AccountStoreV1;
use serde::Serialize;
use serial_test::serial;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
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

fn chatgpt_auth(prefix: &str, refresh_token: &str) -> AuthDotJsonCompat {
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
            refresh_token: refresh_token.to_string(),
            account_id: Some(format!("{prefix}-workspace")),
        }),
        last_refresh: Some(Utc::now()),
    }
}

fn write_script(path: &Path, body: &str) {
    fs::write(path, body).expect("write script");
    let mut perms = fs::metadata(path).expect("metadata").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).expect("chmod");
}

#[test]
#[serial]
fn login_archives_staged_auth() {
    let temp = tempdir().expect("tempdir");
    let shared_home = temp.path().join("shared-home");
    fs::create_dir_all(&shared_home).expect("create shared home");

    let store_path = temp.path().join("accounts.json");
    let lock_path = temp.path().join("accounts.lock");
    let script_path = temp.path().join("fake-codex.sh");
    write_script(
        &script_path,
        "#!/bin/sh\nset -eu\nprintf '%s' \"$FAKE_AUTH_JSON\" > \"$CODEX_HOME/auth.json\"\n",
    );

    let auth = chatgpt_auth("work", "stage-refresh");
    let auth_json = serde_json::to_string_pretty(&auth).expect("serialize auth");

    unsafe {
        std::env::set_var("CODEX_ACCOUNTS_STORE_PATH", &store_path);
        std::env::set_var("CODEX_ACCOUNTS_LOCK_PATH", &lock_path);
        std::env::set_var("FAKE_AUTH_JSON", auth_json);
    }

    let cli = Cli {
        codex_home: Some(shared_home),
        codex_bin: script_path.display().to_string(),
        command: Command::Login(LoginArgs {
            alias: "work".to_string(),
            device_auth: false,
            activate: false,
        }),
    };

    app::run(cli).expect("run login");

    let store: AccountStoreV1 =
        serde_json::from_str(&fs::read_to_string(&store_path).expect("read store"))
            .expect("parse store");
    assert!(store.profiles.contains_key("work"));
    assert_eq!(
        store
            .profiles
            .get("work")
            .expect("profile")
            .auth
            .tokens
            .as_ref()
            .expect("tokens")
            .refresh_token,
        "stage-refresh"
    );

    unsafe {
        std::env::remove_var("CODEX_ACCOUNTS_STORE_PATH");
        std::env::remove_var("CODEX_ACCOUNTS_LOCK_PATH");
        std::env::remove_var("FAKE_AUTH_JSON");
    }
}

#[test]
#[serial]
fn run_syncs_rotated_refresh_token_back_to_store() {
    let temp = tempdir().expect("tempdir");
    let shared_home = temp.path().join("shared-home");
    fs::create_dir_all(&shared_home).expect("create shared home");

    let store_path = temp.path().join("accounts.json");
    let lock_path = temp.path().join("accounts.lock");
    let script_path = temp.path().join("fake-codex.sh");
    let rotated_auth = chatgpt_auth("work", "rotated-refresh");
    let rotated_auth_json = serde_json::to_string_pretty(&rotated_auth).expect("serialize auth");
    write_script(
        &script_path,
        "#!/bin/sh\nset -eu\nprintf '%s' \"$FAKE_AUTH_JSON\" > \"$CODEX_HOME/auth.json\"\nexit 0\n",
    );

    let mut store = AccountStoreV1::default();
    store.profiles.insert(
        "work".to_string(),
        codac::store::profile_from_auth(
            "work".to_string(),
            chatgpt_auth("work", "stale-refresh"),
            codac::store::ProfileSource::Login,
            Utc::now(),
        )
        .expect("profile"),
    );
    codac::store::save_store(&store_path, &store).expect("save store");

    unsafe {
        std::env::set_var("CODEX_ACCOUNTS_STORE_PATH", &store_path);
        std::env::set_var("CODEX_ACCOUNTS_LOCK_PATH", &lock_path);
        std::env::set_var("FAKE_AUTH_JSON", rotated_auth_json);
    }

    let cli = Cli {
        codex_home: Some(shared_home.clone()),
        codex_bin: script_path.display().to_string(),
        command: Command::Run(RunArgs {
            alias: "work".to_string(),
            codex_args: vec!["--version".to_string()],
        }),
    };

    app::run(cli).expect("run wrapper");

    let refreshed: AccountStoreV1 =
        serde_json::from_str(&fs::read_to_string(&store_path).expect("read store"))
            .expect("parse store");
    assert_eq!(
        refreshed
            .profiles
            .get("work")
            .expect("profile")
            .auth
            .tokens
            .as_ref()
            .expect("tokens")
            .refresh_token,
        "rotated-refresh"
    );

    let codex_store = CodexStore::default();
    let active = codex_store
        .load(&shared_home, ActiveStoreMode::File)
        .expect("load active")
        .expect("active auth");
    assert_eq!(
        active.tokens.as_ref().expect("tokens").refresh_token,
        "rotated-refresh"
    );

    unsafe {
        std::env::remove_var("CODEX_ACCOUNTS_STORE_PATH");
        std::env::remove_var("CODEX_ACCOUNTS_LOCK_PATH");
        std::env::remove_var("FAKE_AUTH_JSON");
    }
}
