//! SuperGrok (xAI) subscription authentication (OAuth 2.0 Device Code).
//!
//! Lets you use an xAI / SuperGrok subscription via OAuth instead of a static
//! developer API key. The flow follows RFC 8628 against `https://auth.x.ai`:
//!   1. POST `/oauth2/device/code` to obtain `device_code`, `user_code`, and URL
//!   2. the user authorizes the code in their browser
//!   3. poll POST `/oauth2/token` until `access_token` + `refresh_token` are issued
//!
//! Tokens are stored under `"xai-oauth"` in `~/.laruche/auth.json` without
//! touching sibling providers (such as `"openai-codex"`). Inference uses the
//! OpenAI-compatible xAI API at `https://api.x.ai/v1`.

use anyhow::{anyhow, bail, Context, Result};
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

// --- Constants (OIDC discovery at https://auth.x.ai/.well-known/openid-configuration) ---

pub const XAI_OAUTH_CLIENT_ID: &str = "b1a00492-073a-47ea-816f-4c329264a828";
pub const XAI_OAUTH_ISSUER: &str = "https://auth.x.ai";
pub const XAI_OAUTH_DEVICE_CODE_URL: &str = "https://auth.x.ai/oauth2/device/code";
pub const XAI_OAUTH_TOKEN_URL: &str = "https://auth.x.ai/oauth2/token";
pub const XAI_OAUTH_USERINFO_URL: &str = "https://auth.x.ai/oauth2/userinfo";
pub const XAI_OAUTH_SCOPES: &str = "openid profile email offline_access grok-cli:access api:access";
pub const DEFAULT_XAI_BASE_URL: &str = "https://api.x.ai/v1";
/// Refresh the access token when it has less than 120 s of validity left.
pub const ACCESS_TOKEN_REFRESH_SKEW_SECONDS: i64 = 120;

const PROVIDER_STORE_KEY: &str = "xai-oauth";

// --- Storage model ----------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct XaiTokens {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_refresh: Option<String>,
}

impl XaiTokens {
    pub fn is_usable(&self) -> bool {
        !self.access_token.trim().is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct ProviderState {
    #[serde(default)]
    tokens: Option<XaiTokens>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_refresh: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct AuthStore {
    #[serde(default)]
    providers: HashMap<String, serde_json::Value>,
}

fn home_dir() -> PathBuf {
    if let Ok(p) = std::env::var("USERPROFILE") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    if let Ok(p) = std::env::var("HOME") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    PathBuf::from(".")
}

pub fn auth_store_path() -> PathBuf {
    home_dir().join(".laruche").join("auth.json")
}

fn load_store() -> AuthStore {
    let path = auth_store_path();
    match std::fs::read_to_string(&path) {
        Ok(s) => serde_json::from_str(&s).unwrap_or_default(),
        Err(_) => AuthStore::default(),
    }
}

fn save_store(store: &AuthStore) -> Result<()> {
    let path = auth_store_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating directory {}", parent.display()))?;
    }
    let json = serde_json::to_string_pretty(store)?;
    std::fs::write(&path, json).with_context(|| format!("writing {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// Removes the stored SuperGrok (xAI) tokens.
pub fn clear_xai_tokens() -> Result<()> {
    let mut store = load_store();
    store.providers.remove(PROVIDER_STORE_KEY);
    save_store(&store)
}

/// Reads the stored SuperGrok (xAI) tokens (None if absent or empty).
pub fn read_xai_tokens() -> Option<XaiTokens> {
    let store = load_store();
    let raw = store.providers.get(PROVIDER_STORE_KEY)?;
    let state: ProviderState = serde_json::from_value(raw.clone()).ok()?;
    let tokens = state.tokens?;
    if tokens.is_usable() {
        Some(tokens)
    } else {
        None
    }
}

/// Persists the SuperGrok (xAI) tokens in the LaRuche auth store.
pub fn save_xai_tokens(tokens: &XaiTokens) -> Result<()> {
    let mut store = load_store();
    let last_refresh = tokens.last_refresh.clone().unwrap_or_else(now_iso8601);
    let state = ProviderState {
        tokens: Some(XaiTokens {
            last_refresh: Some(last_refresh.clone()),
            ..tokens.clone()
        }),
        last_refresh: Some(last_refresh),
    };
    store
        .providers
        .insert(PROVIDER_STORE_KEY.to_string(), serde_json::to_value(state)?);
    save_store(&store)
}

// --- JWT / expiry helpers ---------------------------------------------------

fn decode_jwt_claims(token: &str) -> Option<serde_json::Value> {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() < 2 {
        return None;
    }
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(parts[1])
        .ok()?;
    serde_json::from_slice(&payload).ok()
}

/// `true` if the stored access token expires within `skew_seconds`.
pub fn access_token_is_expiring(tokens: &XaiTokens, skew_seconds: i64) -> bool {
    let now = chrono::Utc::now().timestamp();
    if let Some(exp) = tokens.expires_at {
        return now + skew_seconds >= exp;
    }
    if let Some(claims) = decode_jwt_claims(&tokens.access_token) {
        if let Some(exp) = claims.get("exp").and_then(|v| v.as_i64()) {
            return now + skew_seconds >= exp;
        }
    }
    false
}

/// Extracts a human-readable account label (email, username, or sub) if available.
pub fn account_label_from_tokens(tokens: &XaiTokens) -> Option<String> {
    if let Some(acc) = tokens.account.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        return Some(acc.to_string());
    }
    let claims = decode_jwt_claims(&tokens.access_token)?;
    for key in ["email", "preferred_username", "name", "sub"] {
        if let Some(v) = claims.get(key).and_then(|v| v.as_str()).map(str::trim) {
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

fn now_iso8601() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

async fn fetch_userinfo_label(client: &reqwest::Client, access_token: &str) -> Option<String> {
    let resp = client
        .get(XAI_OAUTH_USERINFO_URL)
        .header("Authorization", format!("Bearer {access_token}"))
        .header("Accept", "application/json")
        .timeout(Duration::from_secs(6))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body: serde_json::Value = resp.json().await.ok()?;
    for key in ["email", "preferred_username", "name", "sub"] {
        if let Some(v) = body.get(key).and_then(|v| v.as_str()).map(str::trim) {
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

// --- Read-only import from Grok CLI (~/.grok/auth.json) ---------------------

/// Tries to read valid tokens from `~/.grok/auth.json` without modifying it.
pub fn import_grok_cli_tokens() -> Option<XaiTokens> {
    let grok_home = std::env::var("GROK_HOME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".grok"));
    let auth_path = grok_home.join("auth.json");
    let raw = std::fs::read_to_string(&auth_path).ok()?;
    let parsed: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let src = parsed.get("tokens").unwrap_or(&parsed);
    let access = src.get("access_token").and_then(|v| v.as_str()).unwrap_or("").trim();
    if access.is_empty() {
        return None;
    }
    let refresh = src
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let expires_at = src.get("expires_at").and_then(|v| v.as_i64());
    let candidate = XaiTokens {
        access_token: access.to_string(),
        refresh_token: refresh,
        expires_at,
        account: None,
        last_refresh: None,
    };
    if access_token_is_expiring(&candidate, 0) && candidate.refresh_token.is_empty() {
        return None;
    }
    Some(candidate)
}

// --- OAuth token refresh ----------------------------------------------------

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: Option<String>,
    refresh_token: Option<String>,
    expires_in: Option<i64>,
    #[allow(dead_code)]
    id_token: Option<String>,
}

/// Refreshes the SuperGrok access token using the stored refresh token.
pub async fn refresh_xai_oauth(refresh_token: &str, prev_account: Option<String>) -> Result<XaiTokens> {
    if refresh_token.trim().is_empty() {
        bail!("missing refresh_token: sign in again with SuperGrok.");
    }
    let client = reqwest::Client::new();
    let resp = client
        .post(XAI_OAUTH_TOKEN_URL)
        .header("Accept", "application/json")
        .form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
            ("client_id", XAI_OAUTH_CLIENT_ID),
        ])
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .context("calling the xAI OAuth refresh endpoint")?;

    let status = resp.status();
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        bail!("xAI quota exhausted (429): credentials still valid, retry later.");
    }
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        bail!("xAI token refresh failed (HTTP {status}): {body}");
    }
    let payload: TokenResponse = resp.json().await.context("invalid xAI refresh JSON")?;
    let access = payload
        .access_token
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| anyhow!("xAI refresh without access_token"))?;
    let next_refresh = payload
        .refresh_token
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| refresh_token.to_string());
    let expires_at = payload
        .expires_in
        .filter(|&s| s > 0)
        .map(|s| chrono::Utc::now().timestamp() + s);

    Ok(XaiTokens {
        access_token: access.trim().to_string(),
        refresh_token: next_refresh.trim().to_string(),
        expires_at,
        account: prev_account,
        last_refresh: Some(now_iso8601()),
    })
}

/// Resolves a usable SuperGrok (xAI) access token, refreshing if needed.
pub async fn resolve_xai_access_token() -> Result<String> {
    let tokens = match read_xai_tokens() {
        Some(t) => t,
        None => import_grok_cli_tokens().ok_or_else(|| {
            anyhow!("No SuperGrok credential. Sign in via Settings > Providers.")
        })?,
    };

    if !access_token_is_expiring(&tokens, ACCESS_TOKEN_REFRESH_SKEW_SECONDS) {
        return Ok(tokens.access_token);
    }

    if tokens.refresh_token.trim().is_empty() {
        bail!("SuperGrok access token expired and no refresh_token is stored. Sign in again.");
    }

    match refresh_xai_oauth(&tokens.refresh_token, tokens.account.clone()).await {
        Ok(fresh) => {
            save_xai_tokens(&fresh)?;
            Ok(fresh.access_token)
        }
        Err(e) => {
            if let Some(imported) = import_grok_cli_tokens() {
                if !access_token_is_expiring(&imported, 0) {
                    save_xai_tokens(&imported)?;
                    return Ok(imported.access_token);
                }
            }
            Err(e.context("SuperGrok token refresh failed"))
        }
    }
}

// --- RFC 8628 Device Code Login Flow ----------------------------------------

#[derive(Debug, Deserialize)]
struct DeviceCodeResponse {
    device_code: Option<String>,
    user_code: Option<String>,
    verification_uri: Option<String>,
    verification_uri_complete: Option<String>,
    expires_in: Option<u64>,
    interval: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct OAuthErrorBody {
    error: Option<String>,
    error_description: Option<String>,
}

/// Runs the RFC 8628 device code flow against `https://auth.x.ai` and returns tokens.
/// `on_prompt` receives the browser verification URL and user code.
pub async fn device_code_login<F>(on_prompt: F) -> Result<XaiTokens>
where
    F: FnOnce(&str, &str),
{
    let client = reqwest::Client::new();

    // Step 1: request device code.
    let resp = client
        .post(XAI_OAUTH_DEVICE_CODE_URL)
        .header("Accept", "application/json")
        .form(&[
            ("client_id", XAI_OAUTH_CLIENT_ID),
            ("scope", XAI_OAUTH_SCOPES),
        ])
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .context("requesting xAI device code")?;

    let status = resp.status();
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        bail!("xAI is rate-limiting sign-ins (HTTP 429). Retry in a minute.");
    }
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        bail!("xAI device code request failed (HTTP {status}): {body}");
    }

    let device: DeviceCodeResponse = resp.json().await.context("invalid xAI device code JSON")?;
    let device_code = device
        .device_code
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| anyhow!("xAI device code response without device_code"))?;
    let user_code = device
        .user_code
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| anyhow!("xAI device code response without user_code"))?;
    let verification_url = device
        .verification_uri_complete
        .filter(|s| !s.trim().is_empty())
        .or_else(|| device.verification_uri.filter(|s| !s.trim().is_empty()))
        .unwrap_or_else(|| "https://accounts.x.ai/oauth2/device".to_string());
    let mut poll_interval = device.interval.unwrap_or(5).max(3);
    let expires_secs = device.expires_in.unwrap_or(900).clamp(60, 1800);

    // Step 2: notify caller so the UI displays the link and code.
    on_prompt(&verification_url, &user_code);

    // Step 3: poll token endpoint until approved, denied, or expired.
    let deadline = std::time::Instant::now() + Duration::from_secs(expires_secs);
    while std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_secs(poll_interval)).await;
        let poll = client
            .post(XAI_OAUTH_TOKEN_URL)
            .header("Accept", "application/json")
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("device_code", device_code.as_str()),
                ("client_id", XAI_OAUTH_CLIENT_ID),
            ])
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .context("polling xAI device token")?;

        let poll_status = poll.status();
        if poll_status.is_success() {
            let payload: TokenResponse = poll.json().await.context("invalid xAI token JSON")?;
            let access = payload
                .access_token
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| anyhow!("xAI token response without access_token"))?;
            let refresh = payload.refresh_token.unwrap_or_default();
            let expires_at = payload
                .expires_in
                .filter(|&s| s > 0)
                .map(|s| chrono::Utc::now().timestamp() + s);
            let mut tokens = XaiTokens {
                access_token: access.trim().to_string(),
                refresh_token: refresh.trim().to_string(),
                expires_at,
                account: None,
                last_refresh: Some(now_iso8601()),
            };
            tokens.account = account_label_from_tokens(&tokens);
            if tokens.account.is_none() {
                tokens.account = fetch_userinfo_label(&client, &tokens.access_token).await;
            }
            return Ok(tokens);
        }

        let raw_err = poll.text().await.unwrap_or_default();
        if let Ok(err) = serde_json::from_str::<OAuthErrorBody>(&raw_err) {
            match err.error.as_deref() {
                Some("authorization_pending") => continue,
                Some("slow_down") => {
                    poll_interval = (poll_interval + 5).min(30);
                    continue;
                }
                Some("access_denied") => bail!("Sign-in cancelled or denied on xAI."),
                Some("expired_token") => bail!("Sign-in code expired. Please retry."),
                Some(other) => {
                    let detail = err.error_description.unwrap_or_default();
                    bail!("xAI OAuth error ({other}): {detail}");
                }
                None => {}
            }
        }
        if poll_status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            poll_interval = (poll_interval + 5).min(30);
            continue;
        }
        bail!("xAI device polling failed (HTTP {poll_status}): {raw_err}");
    }

    bail!("SuperGrok sign-in expired. Please retry.")
}

// --- Dynamic model discovery ------------------------------------------------

fn is_non_chat_xai_model(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    lower.contains("imagine")
        || lower.contains("image")
        || lower.contains("video")
        || lower.contains("embed")
        || lower.contains("tts")
        || lower.contains("whisper")
        || lower.contains("audio")
}

/// Parses `GET https://api.x.ai/v1/models` into an ordered, deduplicated list of chat models.
pub fn parse_xai_models_response(body: &serde_json::Value) -> Vec<String> {
    let entries = body
        .get("data")
        .and_then(|v| v.as_array())
        .or_else(|| body.get("models").and_then(|v| v.as_array()));
    let Some(entries) = entries else {
        return Vec::new();
    };

    let collect = |filter_chat: bool| -> Vec<(i64, usize, String)> {
        entries
            .iter()
            .enumerate()
            .filter_map(|(idx, m)| {
                let id = m
                    .get("id")
                    .and_then(|v| v.as_str())
                    .or_else(|| m.get("name").and_then(|v| v.as_str()))?
                    .trim();
                if id.is_empty() {
                    return None;
                }
                if filter_chat && is_non_chat_xai_model(id) {
                    return None;
                }
                let created = m.get("created").and_then(|v| v.as_i64()).unwrap_or(0);
                Some((created, idx, id.to_string()))
            })
            .collect()
    };

    let mut rows = collect(true);
    if rows.is_empty() {
        rows = collect(false);
    }
    // Sort newest models first while keeping API order on ties.
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

    let mut out = Vec::with_capacity(rows.len());
    for (_, _, id) in rows {
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

/// Fetches the current model catalog available to this SuperGrok (xAI) account.
pub async fn discover_xai_models(base_url: &str, access_token: &str) -> Result<Vec<String>> {
    let trimmed = base_url.trim_end_matches('/');
    let url = if trimmed.ends_with("/models") {
        trimmed.to_string()
    } else if trimmed.ends_with("/v1") {
        format!("{trimmed}/models")
    } else {
        format!("{trimmed}/v1/models")
    };

    let client = reqwest::Client::new();
    let resp = client
        .get(&url)
        .header("Authorization", format!("Bearer {access_token}"))
        .header("Accept", "application/json")
        .timeout(Duration::from_secs(12))
        .send()
        .await
        .context("fetching xAI models catalog")?;

    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        bail!("xAI models discovery failed (HTTP {status}): {body}");
    }
    let body: serde_json::Value = resp.json().await.context("invalid xAI models JSON")?;
    Ok(parse_xai_models_response(&body))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_jwt(claims: serde_json::Value) -> String {
        let header = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br#"{"alg":"none"}"#);
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&claims).unwrap());
        format!("{header}.{payload}.sig")
    }

    #[test]
    fn expires_at_takes_priority_over_opaque_token() {
        let past = XaiTokens {
            access_token: "opaque-token".into(),
            expires_at: Some(chrono::Utc::now().timestamp() - 5),
            ..Default::default()
        };
        assert!(access_token_is_expiring(&past, 0));

        let future = XaiTokens {
            access_token: "opaque-token".into(),
            expires_at: Some(chrono::Utc::now().timestamp() + 3600),
            ..Default::default()
        };
        assert!(!access_token_is_expiring(&future, 120));
    }

    #[test]
    fn jwt_exp_and_account_label_detected() {
        let tok = make_jwt(serde_json::json!({
            "email": "user@example.com",
            "exp": chrono::Utc::now().timestamp() + 3600
        }));
        let t = XaiTokens {
            access_token: tok,
            ..Default::default()
        };
        assert!(!access_token_is_expiring(&t, 120));
        assert_eq!(account_label_from_tokens(&t).as_deref(), Some("user@example.com"));
    }

    #[test]
    fn parse_xai_models_filters_media_and_sorts_newest_first() {
        let body = serde_json::json!({
            "data": [
                {"id": "grok-3", "created": 100},
                {"id": "grok-2-image", "created": 300},
                {"id": "grok-4", "created": 250},
                {"id": "grok-4-fast", "created": 200},
                {"id": "grok-4", "created": 150}
            ]
        });
        assert_eq!(
            parse_xai_models_response(&body),
            vec!["grok-4", "grok-4-fast", "grok-3"]
        );
    }
}
