use crate::error::AppError;
use crate::models::User;
use crate::state::{AppState, DbPool};
use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::HeaderMap;
use axum::http::{header::AUTHORIZATION, Method};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use chrono::{Duration, SecondsFormat, Utc};
use rand::RngCore;
use sha2::{Digest, Sha256};

#[derive(Debug, Clone)]
pub struct AuthUser {
    pub id: String,
    #[allow(dead_code)]
    pub email: String,
    #[allow(dead_code)]
    pub name: String,
    pub role: String,
}

#[derive(Debug, Clone)]
pub struct OptionalAuthUser(pub Option<AuthUser>);

impl From<User> for AuthUser {
    fn from(value: User) -> Self {
        Self {
            id: value.id,
            email: value.email,
            name: value.name,
            role: value.role,
        }
    }
}

impl AuthUser {
    pub fn is_admin(&self) -> bool {
        self.role == "admin"
    }
}

pub fn hash_password(password: &str) -> Result<String, AppError> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|error| AppError::internal(error.to_string()))
}

pub fn verify_password(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash)
        .ok()
        .and_then(|parsed| {
            Argon2::default()
                .verify_password(password.as_bytes(), &parsed)
                .ok()
        })
        .is_some()
}

pub fn new_token() -> String {
    let mut bytes = [0_u8; 32];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

pub fn token_hash(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

pub async fn issue_token(pool: &DbPool, user_id: &str) -> Result<String, AppError> {
    let token = new_token();
    let now = Utc::now();
    let expires_at = now + Duration::days(30);
    sqlx::query(
        "INSERT INTO tokens (token_hash, user_id, expires_at, created_at) VALUES (?, ?, ?, ?)",
    )
    .bind(token_hash(&token))
    .bind(user_id)
    .bind(expires_at.to_rfc3339_opts(SecondsFormat::Secs, true))
    .bind(now.to_rfc3339_opts(SecondsFormat::Secs, true))
    .execute(pool)
    .await?;
    Ok(token)
}

pub fn session_cookie(jar: CookieJar, token: String) -> CookieJar {
    let cookie = Cookie::build(("oneimg_session", token))
        .http_only(true)
        .same_site(SameSite::Lax)
        .path("/")
        .build();
    let csrf = Cookie::build(("oneimg_csrf", new_token()))
        .http_only(false)
        .same_site(SameSite::Lax)
        .path("/")
        .build();
    jar.add(cookie).add(csrf)
}

pub fn clear_session_cookie(jar: CookieJar) -> CookieJar {
    let cookie = Cookie::build(("oneimg_session", ""))
        .http_only(true)
        .same_site(SameSite::Lax)
        .path("/")
        .max_age(cookie::time::Duration::seconds(0))
        .build();
    let csrf = Cookie::build(("oneimg_csrf", ""))
        .http_only(false)
        .same_site(SameSite::Lax)
        .path("/")
        .max_age(cookie::time::Duration::seconds(0))
        .build();
    jar.add(cookie).add(csrf)
}

pub fn token_from_headers(headers: &HeaderMap) -> Option<String> {
    if let Some(value) = headers.get(AUTHORIZATION) {
        if let Ok(value) = value.to_str() {
            if let Some(token) = value.strip_prefix("Bearer ") {
                if !token.is_empty() {
                    return Some(token.to_string());
                }
            }
        }
    }
    let jar = CookieJar::from_headers(headers);
    jar.get("oneimg_session")
        .map(|cookie| cookie.value().to_string())
        .filter(|value| !value.is_empty())
}

fn validate_csrf(parts: &Parts) -> Result<(), AppError> {
    let bearer = parts
        .headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("Bearer "));
    if bearer
        || !matches!(
            parts.method,
            Method::POST | Method::PUT | Method::PATCH | Method::DELETE
        )
    {
        return Ok(());
    }
    let jar = CookieJar::from_headers(&parts.headers);
    let cookie = jar
        .get("oneimg_csrf")
        .map(|cookie| cookie.value().to_string())
        .filter(|value| !value.is_empty());
    let header = parts
        .headers
        .get("x-csrf-token")
        .and_then(|value| value.to_str().ok())
        .map(ToString::to_string);
    if cookie.is_none() || cookie != header {
        return Err(AppError::Forbidden);
    }
    Ok(())
}

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        validate_csrf(parts)?;
        let token = token_from_headers(&parts.headers).ok_or(AppError::Unauthorized)?;
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        let user = sqlx::query_as::<_, User>(
            "SELECT u.id, u.email, u.name, u.role, u.created_at
             FROM users u
             INNER JOIN tokens t ON t.user_id = u.id
             WHERE t.token_hash = ? AND t.expires_at > ?",
        )
        .bind(token_hash(&token))
        .bind(now)
        .fetch_optional(&state.pool)
        .await?
        .ok_or(AppError::Unauthorized)?;
        Ok(user.into())
    }
}

impl FromRequestParts<AppState> for OptionalAuthUser {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let Some(token) = token_from_headers(&parts.headers) else {
            return Ok(Self(None));
        };
        validate_csrf(parts)?;
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        let user = sqlx::query_as::<_, User>(
            "SELECT u.id, u.email, u.name, u.role, u.created_at
             FROM users u
             INNER JOIN tokens t ON t.user_id = u.id
             WHERE t.token_hash = ? AND t.expires_at > ?",
        )
        .bind(token_hash(&token))
        .bind(now)
        .fetch_optional(&state.pool)
        .await?;
        Ok(Self(user.map(AuthUser::from)))
    }
}
