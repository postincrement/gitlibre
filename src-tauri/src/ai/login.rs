use crate::dto::{AppErrorDto, CmdResult};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use uuid::Uuid;

const WEBSITE_URL: &str = "https://cursor.com";
const API_URL: &str = "https://api2.cursor.sh";
const KEY_NAME: &str = "GitLibre";
const KEY_TTL_MS: u64 = 90 * 86_400_000;
const POLL_MAX_ATTEMPTS: u32 = 150;
const POLL_BASE_DELAY_MS: u64 = 1_000;
const POLL_MAX_DELAY_MS: u64 = 10_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginHandshake {
    pub uuid: String,
    pub verifier: String,
    pub login_url: String,
}

pub fn create_login_handshake() -> CmdResult<LoginHandshake> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| AppErrorDto {
        code: "internal".into(),
        message: format!("Could not start Cursor sign-in: {e}"),
    })?;
    let verifier = URL_SAFE_NO_PAD.encode(bytes);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let uuid = Uuid::new_v4().to_string();
    let login_url = format!(
        "{WEBSITE_URL}/loginDeepControl?challenge={challenge}&uuid={uuid}&mode=login&redirectTarget=sdk"
    );
    Ok(LoginHandshake {
        uuid,
        verifier,
        login_url,
    })
}

pub async fn complete_cursor_login(
    handshake: &LoginHandshake,
    cancel: &AtomicBool,
) -> CmdResult<String> {
    let tokens = poll_for_login_tokens(handshake, cancel).await?;
    mint_user_api_key(&tokens.access_token).await
}

struct LoginTokens {
    access_token: String,
}

async fn poll_for_login_tokens(
    handshake: &LoginHandshake,
    cancel: &AtomicBool,
) -> CmdResult<LoginTokens> {
    let client = reqwest::Client::new();
    let mut consecutive_errors = 0u32;
    let mut use_get = false;
    let mut saw_pending = false;

    for attempt in 0..POLL_MAX_ATTEMPTS {
        if cancel.load(Ordering::SeqCst) {
            return Err(cancelled());
        }
        let response = if use_get {
            client
                .get(format!(
                    "{API_URL}/auth/poll?uuid={}&verifier={}",
                    urlencoding_lite(&handshake.uuid),
                    urlencoding_lite(&handshake.verifier)
                ))
                .header("accept", "application/json")
                .send()
                .await
        } else {
            client
                .post(format!("{API_URL}/auth/poll"))
                .header("accept", "application/json")
                .json(&json!({
                    "uuid": handshake.uuid,
                    "verifier": handshake.verifier,
                }))
                .send()
                .await
        };

        let response = match response {
            Ok(response) => response,
            Err(_) => {
                consecutive_errors += 1;
                if consecutive_errors >= 3 {
                    return Err(login_failed());
                }
                sleep_backoff(attempt, cancel).await?;
                continue;
            }
        };

        let status = response.status();
        if status.as_u16() == 404 {
            let body = response.text().await.unwrap_or_default();
            let trimmed = body.trim();
            if !saw_pending && !use_get && trimmed != "Not found" {
                use_get = true;
                continue;
            }
            if use_get && route_missing(trimmed) {
                return Err(login_failed());
            }
            saw_pending = true;
            consecutive_errors = 0;
            sleep_backoff(attempt, cancel).await?;
            continue;
        }
        if !status.is_success() {
            consecutive_errors += 1;
            if consecutive_errors >= 3 {
                return Err(login_failed());
            }
            sleep_backoff(attempt, cancel).await?;
            continue;
        }

        let value: Value = response.json().await.map_err(|_| login_failed())?;
        if let Some(access_token) = value
            .get("accessToken")
            .or_else(|| value.get("access_token"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            return Ok(LoginTokens {
                access_token: access_token.to_string(),
            });
        }
        return Err(login_failed());
    }

    Err(AppErrorDto {
        code: "authentication_failed".into(),
        message: "Cursor sign-in timed out. Try again.".into(),
    })
}

async fn mint_user_api_key(access_token: &str) -> CmdResult<String> {
    if let Some(existing) = find_named_gitlibre_key(access_token).await {
        if let Some(secret) = reuse_named_key(access_token, &existing).await {
            return Ok(secret);
        }
    }

    let expires_at = now_ms().saturating_add(KEY_TTL_MS);
    match mint_named_key(access_token, KEY_NAME, expires_at).await {
        Ok(key) => Ok(key),
        Err(err) if is_duplicate_key_name(&err) => {
            if let Some(existing) = find_named_gitlibre_key(access_token).await {
                if let Some(secret) = reuse_named_key(access_token, &existing).await {
                    return Ok(secret);
                }
                let _ = revoke_named_key(access_token, &existing).await;
                if let Ok(key) = mint_named_key(access_token, KEY_NAME, expires_at).await {
                    return Ok(key);
                }
            }
            mint_named_key(access_token, &unique_key_name(), expires_at).await
        }
        Err(err) => Err(err),
    }
}

async fn mint_named_key(access_token: &str, name: &str, expires_at: u64) -> CmdResult<String> {
    match create_service_token(access_token, name, expires_at).await {
        Ok(key) => Ok(key),
        Err(err) if err.code == "unimplemented" => {
            create_user_api_key(access_token, name, expires_at).await
        }
        Err(err) => Err(err),
    }
}

fn unique_key_name() -> String {
    format!("{KEY_NAME} {}", Uuid::new_v4())
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum NamedGitLibreKey {
    ServiceToken { public_id: String },
    UserApiKey { id: i64 },
}

async fn find_named_gitlibre_key(access_token: &str) -> Option<NamedGitLibreKey> {
    if let Ok(value) = dashboard_post(
        access_token,
        "ListServiceTokens",
        json!({ "currentUser": true }),
    )
    .await
    {
        if let Some(found) = find_service_token_by_name(&value, KEY_NAME) {
            return Some(found);
        }
    }

    if let Ok(value) = dashboard_post(access_token, "ListCursorApiKeys", json!({})).await {
        if let Some(found) = find_cursor_api_key_by_name(&value, KEY_NAME) {
            return Some(found);
        }
    }

    if let Ok(value) = dashboard_post(access_token, "ListUserApiKeys", json!({})).await {
        if let Some(found) = find_user_api_key_by_name(&value, KEY_NAME) {
            return Some(found);
        }
    }

    None
}

async fn reuse_named_key(access_token: &str, existing: &NamedGitLibreKey) -> Option<String> {
    match existing {
        NamedGitLibreKey::ServiceToken { public_id } => {
            // Rotate returns a new secret. Cursor never re-displays the old one.
            // Some login sessions can list keys but cannot rotate them.
            let value = dashboard_post(
                access_token,
                "RotateServiceToken",
                json!({
                    "currentUser": true,
                    "publicId": public_id,
                }),
            )
            .await
            .ok()?;
            extract_minted_key(&value)
        }
        NamedGitLibreKey::UserApiKey { .. } => {
            // Cursor never returns an existing user-key secret.
            None
        }
    }
}

async fn revoke_named_key(access_token: &str, existing: &NamedGitLibreKey) -> CmdResult<()> {
    match existing {
        NamedGitLibreKey::ServiceToken { public_id } => {
            dashboard_post(
                access_token,
                "RevokeServiceToken",
                json!({
                    "currentUser": true,
                    "publicId": public_id,
                }),
            )
            .await?;
            Ok(())
        }
        NamedGitLibreKey::UserApiKey { id } => {
            dashboard_post(access_token, "RevokeUserApiKey", json!({ "id": id })).await?;
            Ok(())
        }
    }
}

fn find_service_token_by_name(value: &Value, name: &str) -> Option<NamedGitLibreKey> {
    let tokens = value
        .get("serviceTokens")
        .or_else(|| value.get("service_tokens"))
        .and_then(Value::as_array)?;
    tokens.iter().find_map(|token| {
        if !key_name_matches(token, name) || key_is_inactive(token) {
            return None;
        }
        let public_id = token
            .get("publicId")
            .or_else(|| token.get("public_id"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())?;
        Some(NamedGitLibreKey::ServiceToken {
            public_id: public_id.to_string(),
        })
    })
}

fn find_cursor_api_key_by_name(value: &Value, name: &str) -> Option<NamedGitLibreKey> {
    let keys = value.get("keys").and_then(Value::as_array)?;
    keys.iter().find_map(|entry| {
        if let Some(token) = entry.get("serviceToken").or_else(|| entry.get("service_token")) {
            return find_service_token_by_name(&json!({ "serviceTokens": [token] }), name);
        }
        if let Some(api_key) = entry.get("apiKey").or_else(|| entry.get("api_key")) {
            return find_user_api_key_by_name(&json!({ "apiKeys": [api_key] }), name);
        }
        None
    })
}

fn find_user_api_key_by_name(value: &Value, name: &str) -> Option<NamedGitLibreKey> {
    let keys = value
        .get("apiKeys")
        .or_else(|| value.get("api_keys"))
        .and_then(Value::as_array)?;
    keys.iter().find_map(|key| {
        if !key_name_matches(key, name) {
            return None;
        }
        let id = key.get("id").and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_u64().map(|n| n as i64))
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })?;
        Some(NamedGitLibreKey::UserApiKey { id })
    })
}

fn key_name_matches(value: &Value, name: &str) -> bool {
    value
        .get("name")
        .and_then(Value::as_str)
        .is_some_and(|found| found == name || found.starts_with(&format!("{name} ")))
}

fn key_is_inactive(value: &Value) -> bool {
    let revoked = value
        .get("revokedAt")
        .or_else(|| value.get("revoked_at"))
        .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
        .unwrap_or(0);
    let disabled = value
        .get("disabledAt")
        .or_else(|| value.get("disabled_at"))
        .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
        .unwrap_or(0);
    revoked > 0 || disabled > 0
}

fn is_duplicate_key_name(err: &AppErrorDto) -> bool {
    err.message
        .to_ascii_lowercase()
        .contains("already exists")
}

async fn create_service_token(
    access_token: &str,
    name: &str,
    expires_at: u64,
) -> CmdResult<String> {
    let value = dashboard_post(
        access_token,
        "CreateServiceToken",
        service_token_request_body(name, expires_at),
    )
    .await?;
    extract_minted_key(&value).ok_or_else(|| AppErrorDto {
        code: "authentication_failed".into(),
        message: "Cursor sign-in succeeded, but no API key was returned.".into(),
    })
}

fn extract_minted_key(value: &Value) -> Option<String> {
    for path in [
        "/secret",
        "/apiKey",
        "/api_key",
        "/serviceToken/secret",
        "/service_token/secret",
    ] {
        if let Some(key) = value
            .pointer(path)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(key.to_string());
        }
    }
    None
}

async fn create_user_api_key(
    access_token: &str,
    name: &str,
    expires_at: u64,
) -> CmdResult<String> {
    let value = dashboard_post(
        access_token,
        "CreateUserApiKey",
        json!({
            "name": name,
            "expiresAt": expires_at.to_string(),
        }),
    )
    .await?;
    value
        .get("apiKey")
        .or_else(|| value.get("api_key"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| AppErrorDto {
            code: "authentication_failed".into(),
            message: "Cursor sign-in succeeded, but no API key was returned.".into(),
        })
}

/// Connect JSON encodes protobuf `oneof owner` as a top-level field.
/// Nesting it under `owner` makes Cursor treat the request as a team/org key.
fn service_token_request_body(name: &str, expires_at: u64) -> Value {
    json!({
        "currentUser": true,
        "name": name,
        "permissionIds": ["cli:session", "agent:*"],
        "expiresAt": expires_at.to_string(),
    })
}

async fn dashboard_post(access_token: &str, method: &str, body: Value) -> CmdResult<Value> {
    let response = reqwest::Client::new()
        .post(format!(
            "{API_URL}/aiserver.v1.DashboardService/{method}"
        ))
        .header("authorization", format!("Bearer {access_token}"))
        .header("content-type", "application/json")
        .header("connect-protocol-version", "1")
        .json(&body)
        .send()
        .await
        .map_err(|e| AppErrorDto {
            code: "network_unavailable".into(),
            message: format!("Could not finish Cursor sign-in: {e}"),
        })?;
    let status = response.status();
    let value: Value = response.json().await.unwrap_or(Value::Null);
    if status.as_u16() == 501
        || value
            .get("code")
            .and_then(Value::as_str)
            .is_some_and(|c| c.eq_ignore_ascii_case("unimplemented"))
    {
        return Err(AppErrorDto {
            code: "unimplemented".into(),
            message: "CreateServiceToken is not available.".into(),
        });
    }
    if !status.is_success() {
        let message = value
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Cursor sign-in could not create an API key.");
        return Err(AppErrorDto {
            code: "authentication_failed".into(),
            message: message.to_string(),
        });
    }
    Ok(value)
}

async fn sleep_backoff(attempt: u32, cancel: &AtomicBool) -> CmdResult<()> {
    let delay = ((POLL_BASE_DELAY_MS as f64) * 1.2f64.powi(attempt as i32)) as u64;
    let delay = delay.min(POLL_MAX_DELAY_MS);
    let steps = (delay / 100).max(1);
    for _ in 0..steps {
        if cancel.load(Ordering::SeqCst) {
            return Err(cancelled());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Ok(())
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn urlencoding_lite(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn route_missing(body: &str) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return false;
    };
    value
        .get("message")
        .and_then(Value::as_str)
        .is_some_and(|m| m.contains("not found") && m.starts_with("Route "))
}

fn cancelled() -> AppErrorDto {
    AppErrorDto {
        code: "cancelled".into(),
        message: "Cursor sign-in was cancelled.".into(),
    }
}

fn login_failed() -> AppErrorDto {
    AppErrorDto {
        code: "authentication_failed".into(),
        message: "Cursor sign-in failed or timed out. Try again.".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_matches_sdk_pkce_shape() {
        let handshake = create_login_handshake().unwrap();
        assert_eq!(handshake.verifier.len(), 43);
        assert!(handshake.login_url.starts_with(
            "https://cursor.com/loginDeepControl?challenge="
        ));
        assert!(handshake.login_url.contains(&format!("&uuid={}", handshake.uuid)));
        assert!(handshake.login_url.contains("&mode=login&redirectTarget=sdk"));
        let expected = URL_SAFE_NO_PAD.encode(Sha256::digest(handshake.verifier.as_bytes()));
        assert!(handshake.login_url.contains(&format!("challenge={expected}")));
    }

    #[test]
    fn service_token_request_marks_personal_owner() {
        let body = service_token_request_body("GitLibre test", 1_800_000_000_000);
        assert_eq!(body.get("currentUser"), Some(&json!(true)));
        assert!(body.get("owner").is_none());
        assert_eq!(body.get("name").and_then(Value::as_str), Some("GitLibre test"));
        assert_eq!(
            body.get("permissionIds"),
            Some(&json!(["cli:session", "agent:*"]))
        );
    }

    #[test]
    fn extract_minted_key_reads_secret_fields() {
        assert_eq!(
            extract_minted_key(&json!({ "secret": " grok_abc " })).as_deref(),
            Some("grok_abc")
        );
        assert_eq!(
            extract_minted_key(&json!({ "serviceToken": { "secret": "grok_nested" } })).as_deref(),
            Some("grok_nested")
        );
    }

    #[test]
    fn finds_named_service_token() {
        let found = find_service_token_by_name(
            &json!({
                "serviceTokens": [
                    { "publicId": "other", "name": "Other" },
                    { "publicId": "gl-1", "name": "GitLibre" }
                ]
            }),
            "GitLibre",
        );
        assert_eq!(
            found,
            Some(NamedGitLibreKey::ServiceToken {
                public_id: "gl-1".into()
            })
        );
    }

    #[test]
    fn finds_legacy_gitlibre_uuid_name() {
        let found = find_user_api_key_by_name(
            &json!({
                "apiKeys": [{ "id": 42, "name": "GitLibre 123e4567-e89b-12d3-a456-426614174000" }]
            }),
            "GitLibre",
        );
        assert_eq!(found, Some(NamedGitLibreKey::UserApiKey { id: 42 }));
    }

    #[test]
    fn unique_key_name_keeps_gitlibre_prefix() {
        let name = unique_key_name();
        assert!(name.starts_with("GitLibre "));
        assert_ne!(name, unique_key_name());
    }
}
