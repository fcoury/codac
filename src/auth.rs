use anyhow::Context;
use anyhow::Result;
use base64::Engine;
use chrono::DateTime;
use chrono::Utc;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuthModeCompat {
    ApiKey,
    Chatgpt,
    ChatgptAuthTokens,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuthDotJsonCompat {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_mode: Option<AuthModeCompat>,

    #[serde(rename = "OPENAI_API_KEY")]
    pub openai_api_key: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<TokenDataCompat>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_refresh: Option<DateTime<Utc>>,
}

impl AuthDotJsonCompat {
    pub fn resolved_mode(&self) -> AuthModeCompat {
        if let Some(mode) = self.auth_mode {
            return mode;
        }

        if self.openai_api_key.is_some() {
            AuthModeCompat::ApiKey
        } else {
            AuthModeCompat::Chatgpt
        }
    }

    pub fn summary(&self) -> Result<AccountSummary> {
        let mode = self.resolved_mode();
        if mode != AuthModeCompat::Chatgpt {
            anyhow::bail!("only managed ChatGPT auth is supported, found {mode:?}");
        }

        let tokens = self
            .tokens
            .as_ref()
            .context("managed ChatGPT auth is missing tokens")?;
        let workspace_id = tokens
            .id_token
            .chatgpt_account_id
            .clone()
            .or_else(|| tokens.account_id.clone());
        let email = tokens.id_token.email.clone();
        let plan = tokens.id_token.chatgpt_plan_type.clone();

        Ok(AccountSummary {
            email,
            workspace_id,
            plan,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TokenDataCompat {
    #[serde(
        deserialize_with = "deserialize_id_token",
        serialize_with = "serialize_id_token"
    )]
    pub id_token: IdTokenInfoCompat,
    pub access_token: String,
    pub refresh_token: String,
    pub account_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdTokenInfoCompat {
    pub email: Option<String>,
    pub chatgpt_plan_type: Option<String>,
    pub chatgpt_user_id: Option<String>,
    pub chatgpt_account_id: Option<String>,
    pub raw_jwt: String,
}

impl Default for IdTokenInfoCompat {
    fn default() -> Self {
        Self {
            email: None,
            chatgpt_plan_type: None,
            chatgpt_user_id: None,
            chatgpt_account_id: None,
            raw_jwt: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountSummary {
    pub email: Option<String>,
    pub workspace_id: Option<String>,
    pub plan: Option<String>,
}

#[derive(Deserialize)]
struct IdClaims {
    #[serde(default)]
    email: Option<String>,
    #[serde(rename = "https://api.openai.com/profile", default)]
    profile: Option<ProfileClaims>,
    #[serde(rename = "https://api.openai.com/auth", default)]
    auth: Option<AuthClaims>,
}

#[derive(Deserialize)]
struct ProfileClaims {
    #[serde(default)]
    email: Option<String>,
}

#[derive(Deserialize)]
struct AuthClaims {
    #[serde(default)]
    chatgpt_plan_type: Option<String>,
    #[serde(default)]
    chatgpt_user_id: Option<String>,
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    chatgpt_account_id: Option<String>,
}

pub fn parse_chatgpt_jwt_claims(jwt: &str) -> Result<IdTokenInfoCompat> {
    let mut parts = jwt.split('.');
    let (_header, payload_b64, _sig) = match (parts.next(), parts.next(), parts.next()) {
        (Some(h), Some(p), Some(s)) if !h.is_empty() && !p.is_empty() && !s.is_empty() => (h, p, s),
        _ => anyhow::bail!("invalid ID token format"),
    };

    let payload_bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload_b64)
        .context("failed to decode ID token payload")?;
    let claims: IdClaims =
        serde_json::from_slice(&payload_bytes).context("failed to parse ID token payload")?;
    let email = claims
        .email
        .or_else(|| claims.profile.and_then(|profile| profile.email));

    Ok(match claims.auth {
        Some(auth) => IdTokenInfoCompat {
            email,
            chatgpt_plan_type: auth.chatgpt_plan_type,
            chatgpt_user_id: auth.chatgpt_user_id.or(auth.user_id),
            chatgpt_account_id: auth.chatgpt_account_id,
            raw_jwt: jwt.to_string(),
        },
        None => IdTokenInfoCompat {
            email,
            raw_jwt: jwt.to_string(),
            ..Default::default()
        },
    })
}

fn deserialize_id_token<'de, D>(deserializer: D) -> std::result::Result<IdTokenInfoCompat, D::Error>
where
    D: Deserializer<'de>,
{
    let jwt = String::deserialize(deserializer)?;
    parse_chatgpt_jwt_claims(&jwt).map_err(serde::de::Error::custom)
}

fn serialize_id_token<S>(
    id_token: &IdTokenInfoCompat,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error>
where
    S: Serializer,
{
    serializer.serialize_str(&id_token.raw_jwt)
}

pub fn auths_match_identity(left: &AuthDotJsonCompat, right: &AuthDotJsonCompat) -> bool {
    let Ok(left_summary) = left.summary() else {
        return false;
    };
    let Ok(right_summary) = right.summary() else {
        return false;
    };

    match (
        left_summary.workspace_id.as_deref(),
        right_summary.workspace_id.as_deref(),
    ) {
        (Some(left_workspace), Some(right_workspace)) => left_workspace == right_workspace,
        _ => left_summary.email == right_summary.email && left_summary.email.is_some(),
    }
}

pub fn summary_display(summary: &AccountSummary) -> String {
    let email = summary.email.as_deref().unwrap_or("unknown-email");
    let workspace = summary
        .workspace_id
        .as_deref()
        .unwrap_or("unknown-workspace");
    let plan = summary.plan.as_deref().unwrap_or("unknown");
    format!("{email} | workspace={workspace} | plan={plan}")
}

pub fn jwt_auth_claims(jwt: &str) -> serde_json::Map<String, Value> {
    let mut parts = jwt.split('.');
    let (_header, payload_b64, _sig) = match (parts.next(), parts.next(), parts.next()) {
        (Some(h), Some(p), Some(s)) if !h.is_empty() && !p.is_empty() && !s.is_empty() => (h, p, s),
        _ => return serde_json::Map::new(),
    };

    let payload_bytes = match base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload_b64) {
        Ok(bytes) => bytes,
        Err(_) => return serde_json::Map::new(),
    };

    match serde_json::from_slice::<Value>(&payload_bytes) {
        Ok(mut value) => value
            .get_mut("https://api.openai.com/auth")
            .and_then(Value::as_object_mut)
            .cloned()
            .unwrap_or_default(),
        Err(_) => serde_json::Map::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn resolved_mode_defaults_to_chatgpt_without_api_key() {
        let auth = AuthDotJsonCompat {
            auth_mode: None,
            openai_api_key: None,
            tokens: None,
            last_refresh: None,
        };

        assert_eq!(auth.resolved_mode(), AuthModeCompat::Chatgpt);
    }
}
