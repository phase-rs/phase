use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use axum::http::header::SET_COOKIE;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use rand::RngCore;
use sha2::{Digest, Sha256};

use crate::config::now_ms_global;
use crate::db::db;
use crate::AppState;

pub const SESSION_COOKIE: &str = "site_session";
pub const GUEST_COOKIE: &str = "site_vid";
const SESSION_DAYS: i64 = 180;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SessionUser {
    pub id: i64,
    pub handle: String,
    pub display_name: String,
}

pub fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::rng().fill_bytes(&mut buf);
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha256_hex(input: &str) -> String {
    let mut h = Sha256::new();
    h.update(input.as_bytes());
    format!("{:x}", h.finalize())
}

pub fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

pub fn normalize_handle(raw: &str) -> Result<String, String> {
    let h = raw.trim().to_ascii_lowercase();
    if h.len() < 3 || h.len() > 24 {
        return Err("handle must be 3–24 characters".into());
    }
    if !h
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        return Err("handle may only use letters, digits and underscore".into());
    }
    if !h
        .chars()
        .next()
        .map(|c| c.is_ascii_alphanumeric())
        .unwrap_or(false)
    {
        return Err("handle must start with a letter or digit".into());
    }
    Ok(h)
}

pub fn normalize_display_name(raw: Option<&str>, fallback: &str) -> Result<String, String> {
    let Some(s) = raw else {
        return Ok(fallback.to_string());
    };
    let cleaned: String = s.chars().filter(|c| !c.is_control()).collect();
    let cleaned = cleaned.trim().to_string();
    if cleaned.is_empty() {
        return Ok(fallback.to_string());
    }
    if cleaned.chars().count() > 32 {
        return Err("display name must be 32 characters or fewer".into());
    }
    Ok(cleaned)
}

pub fn hash_password(password: &str) -> Result<String, String> {
    if password.chars().count() < 10 {
        return Err("password must be at least 10 characters".into());
    }
    if password.chars().count() > 200 {
        return Err("password must be 200 characters or fewer".into());
    }
    let mut salt_bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut salt_bytes);
    let salt = SaltString::encode_b64(&salt_bytes).map_err(|e| e.to_string())?;
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|_| "could not hash password".to_string())
}

pub fn verify_password(password: &str, encoded: &str) -> bool {
    match PasswordHash::new(encoded) {
        Ok(parsed) => Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok(),
        Err(_) => false,
    }
}

pub fn new_session() -> (String, String) {
    let raw = random_hex(32);
    let hash = sha256_hex(&raw);
    (raw, hash)
}

pub fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get("cookie")?.to_str().ok()?;
    for part in raw.split(';') {
        let part = part.trim();
        let (k, v) = part.split_once('=')?;
        if k.trim() == name {
            return Some(v.trim().to_string());
        }
    }
    None
}

pub fn session_cookie(state: &AppState, raw: &str) -> HeaderValue {
    let mut v = format!(
        "{SESSION_COOKIE}={raw}; Path=/; Max-Age={}; HttpOnly; SameSite=Lax",
        SESSION_DAYS * 86_400
    );
    if state.cfg.cookie_secure {
        v.push_str("; Secure");
    }
    HeaderValue::from_str(&v)
        .unwrap_or_else(|_| HeaderValue::from_static("site_session=; Path=/; Max-Age=0"))
}

pub fn clear_session_cookie() -> HeaderValue {
    HeaderValue::from_static("site_session=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax")
}

pub fn session_user(state: &AppState, headers: &HeaderMap) -> Option<SessionUser> {
    let raw = cookie_value(headers, SESSION_COOKIE)?;
    let hash = sha256_hex(&raw);
    let now = state.clock.now_ms();
    let conn = db(state);
    let mut stmt = conn
        .prepare(
            "SELECT u.id, u.handle, u.display_name, s.expires_at, s.last_seen_at
             FROM sessions s JOIN users u ON u.id = s.user_id
             WHERE s.token_hash = ?1 AND s.expires_at > ?2",
        )
        .ok()?;
    let row = stmt
        .query_row(rusqlite::params![hash, now], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
            ))
        })
        .ok()?;
    drop(stmt);
    if now - row.4 > 86_400_000 {
        let _ = conn.execute(
            "UPDATE sessions SET expires_at = ?1, last_seen_at = ?2 WHERE token_hash = ?3",
            rusqlite::params![now + SESSION_DAYS * 86_400_000, now, hash],
        );
    }
    let _ = row.3;
    Some(SessionUser {
        id: row.0,
        handle: row.1,
        display_name: row.2,
    })
}

pub fn origin_allowed(state: &AppState, headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get("origin").and_then(|v| v.to_str().ok()) else {
        return true;
    };
    let expected = state.cfg.origin.trim_end_matches('/');
    if origin.trim_end_matches('/') == expected {
        return true;
    }
    if let Some(dev) = &state.cfg.dev_origin {
        if origin.trim_end_matches('/') == dev.trim_end_matches('/') {
            return true;
        }
    }
    false
}

pub struct AuthError(pub StatusCode, pub &'static str);

impl IntoResponse for AuthError {
    fn into_response(self) -> Response {
        (self.0, Json(serde_json::json!({ "error": self.1 }))).into_response()
    }
}

pub fn require_origin(state: &AppState, headers: &HeaderMap) -> Result<(), AuthError> {
    if origin_allowed(state, headers) {
        Ok(())
    } else {
        Err(AuthError(
            StatusCode::FORBIDDEN,
            "cross-origin request refused",
        ))
    }
}

pub fn require_session(state: &AppState, headers: &HeaderMap) -> Result<SessionUser, AuthError> {
    session_user(state, headers).ok_or(AuthError(StatusCode::UNAUTHORIZED, "not signed in"))
}

/// Periodic cleanup of expired sessions.
pub fn sweep_sessions(state: &AppState) {
    let now = now_ms_global();
    let conn = db(state);
    let _ = conn.execute(
        "DELETE FROM sessions WHERE expires_at <= ?1",
        rusqlite::params![now],
    );
}

#[allow(dead_code)]
pub fn set_cookie(headers: &mut HeaderMap, value: HeaderValue) {
    headers.insert(SET_COOKIE, value);
}
