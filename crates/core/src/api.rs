use crate::auth::{
    clear_session_cookie, hash_password, issue_token, session_cookie, token_from_headers,
    token_hash, verify_password, AuthUser,
};
use crate::error::AppError;
use crate::license;
use crate::models::{
    Album, AlbumRequest, AuthResponse, InstallRequest, LoginRequest, Photo, RegisterRequest, Share,
    ShareRequest, User,
};
use crate::state::AppState;
use axum::extract::{Multipart, Path as AxumPath, State};
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::{Json, Router};
use axum_extra::extract::cookie::CookieJar;
use chrono::{SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use sqlx::FromRow;
use std::collections::HashMap;
use std::path::Path;
use tokio::fs;
use tower_http::cors::CorsLayer;
use tower_http::services::ServeDir;
use tower_http::trace::TraceLayer;
use uuid::Uuid;

#[derive(Debug, FromRow)]
struct UserWithPassword {
    id: String,
    email: String,
    name: String,
    role: String,
    password_hash: String,
    created_at: String,
}

fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn validate_credentials(email: &str, password: &str) -> Result<String, AppError> {
    let email = email.trim().to_lowercase();
    if !email.contains('@') {
        return Err(AppError::bad_request("email is invalid"));
    }
    if password.len() < 8 {
        return Err(AppError::bad_request(
            "password must be at least 8 characters",
        ));
    }
    Ok(email)
}

fn default_name(email: &str, name: Option<String>) -> String {
    name.filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| email.split('@').next().unwrap_or("user").to_string())
}

async fn user_count(pool: &sqlx::SqlitePool) -> Result<i64, AppError> {
    Ok(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM users")
        .fetch_one(pool)
        .await?)
}

async fn fetch_user(pool: &sqlx::SqlitePool, id: &str) -> Result<User, AppError> {
    sqlx::query_as::<_, User>("SELECT id, email, name, role, created_at FROM users WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AppError::not_found("user not found"))
}

pub fn router(state: AppState) -> Router {
    let upload_dir = state.config.upload_dir.clone();
    Router::new()
        .route("/health", get(health))
        .route("/api/v2", get(service_info))
        .route("/api/v2/license/status", get(license_status))
        .route("/api/v2/settings/public", get(public_settings))
        .route("/api/v2/install", post(install))
        .route("/api/v2/auth/register", post(register))
        .route("/api/v2/auth/login", post(login))
        .route("/api/v2/auth/logout", post(logout))
        .route("/api/v2/user/me", get(me))
        .route("/api/v2/user/photos", get(list_photos))
        .route("/api/v2/user/photos/upload", post(upload_photo))
        .route(
            "/api/v2/user/photos/{id}",
            get(get_photo).delete(delete_photo),
        )
        .route("/api/v2/user/albums", get(list_albums).post(create_album))
        .route("/api/v2/user/shares", post(create_share))
        .route("/api/v2/shares/{token}", get(get_share))
        .route("/api/v3/me", get(me))
        .route("/internal/v1/admin/overview", get(admin_overview))
        .route(
            "/internal/v1/admin/settings",
            get(admin_settings).put(update_settings),
        )
        .nest_service("/uploads", ServeDir::new(upload_dir))
        .layer(CorsLayer::permissive())
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

async fn health() -> Json<Value> {
    Json(json!({
        "status": "ok",
        "service": "OneimgPro",
        "version": env!("CARGO_PKG_VERSION")
    }))
}

async fn service_info(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "brand": state.config.brand,
        "version": state.config.version,
        "api": {
            "v2": "/api/v2",
            "v3": "/api/v3",
            "admin": "/internal/v1/admin"
        }
    }))
}

async fn license_status(State(state): State<AppState>) -> Json<license::LicenseStatus> {
    Json(license::status(&state.config))
}

async fn public_settings(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let rows = sqlx::query_as::<_, (String, String)>("SELECT key, value FROM settings")
        .fetch_all(&state.pool)
        .await?;
    let mut settings = Map::new();
    for (key, value) in rows {
        settings.insert(key, Value::String(value));
    }
    if !settings.contains_key("site_name") {
        settings.insert(
            "site_name".to_string(),
            Value::String("OneimgPro".to_string()),
        );
    }
    settings.insert(
        "brand".to_string(),
        Value::String(state.config.brand.clone()),
    );
    settings.insert(
        "version".to_string(),
        Value::String(state.config.version.clone()),
    );
    settings.insert(
        "license_mode".to_string(),
        Value::String(state.config.license_mode.clone()),
    );
    Ok(Json(Value::Object(settings)))
}

async fn install(
    State(state): State<AppState>,
    jar: CookieJar,
    Json(request): Json<InstallRequest>,
) -> Result<(CookieJar, Json<AuthResponse>), AppError> {
    if user_count(&state.pool).await? > 0 {
        return Err(AppError::bad_request("already installed"));
    }
    let email = validate_credentials(&request.email, &request.password)?;
    let name = default_name(&email, request.name);
    let id = Uuid::new_v4().to_string();
    let created_at = now();
    let password_hash = hash_password(&request.password)?;
    sqlx::query(
        "INSERT INTO users (id, email, name, password_hash, role, created_at)
         VALUES (?, ?, ?, ?, 'admin', ?)",
    )
    .bind(&id)
    .bind(&email)
    .bind(&name)
    .bind(password_hash)
    .bind(&created_at)
    .execute(&state.pool)
    .await?;
    let site_name = request
        .site_name
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "OneimgPro".to_string());
    sqlx::query(
        "INSERT INTO settings (key, value, updated_at) VALUES ('site_name', ?, ?)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
    )
    .bind(site_name)
    .bind(now())
    .execute(&state.pool)
    .await?;
    let token = issue_token(&state.pool, &id).await?;
    let user = fetch_user(&state.pool, &id).await?;
    Ok((
        session_cookie(jar, token.clone()),
        Json(AuthResponse { token, user }),
    ))
}

async fn register(
    State(state): State<AppState>,
    jar: CookieJar,
    Json(request): Json<RegisterRequest>,
) -> Result<(CookieJar, Json<AuthResponse>), AppError> {
    let email = validate_credentials(&request.email, &request.password)?;
    let exists = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM users WHERE email = ?")
        .bind(&email)
        .fetch_one(&state.pool)
        .await?;
    if exists > 0 {
        return Err(AppError::bad_request("email already exists"));
    }
    let role = if user_count(&state.pool).await? == 0 {
        "admin"
    } else {
        "user"
    };
    let id = Uuid::new_v4().to_string();
    let name = default_name(&email, request.name);
    let password_hash = hash_password(&request.password)?;
    sqlx::query(
        "INSERT INTO users (id, email, name, password_hash, role, created_at)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(&email)
    .bind(&name)
    .bind(password_hash)
    .bind(role)
    .bind(now())
    .execute(&state.pool)
    .await?;
    let token = issue_token(&state.pool, &id).await?;
    let user = fetch_user(&state.pool, &id).await?;
    Ok((
        session_cookie(jar, token.clone()),
        Json(AuthResponse { token, user }),
    ))
}

async fn login(
    State(state): State<AppState>,
    jar: CookieJar,
    Json(request): Json<LoginRequest>,
) -> Result<(CookieJar, Json<AuthResponse>), AppError> {
    let email = request.email.trim().to_lowercase();
    let user = sqlx::query_as::<_, UserWithPassword>(
        "SELECT id, email, name, role, password_hash, created_at
         FROM users WHERE email = ?",
    )
    .bind(&email)
    .fetch_optional(&state.pool)
    .await?
    .ok_or(AppError::Unauthorized)?;
    if !verify_password(&request.password, &user.password_hash) {
        return Err(AppError::Unauthorized);
    }
    let token = issue_token(&state.pool, &user.id).await?;
    let public_user = User {
        id: user.id,
        email: user.email,
        name: user.name,
        role: user.role,
        created_at: user.created_at,
    };
    Ok((
        session_cookie(jar, token.clone()),
        Json(AuthResponse {
            token,
            user: public_user,
        }),
    ))
}

async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
    jar: CookieJar,
) -> Result<(CookieJar, Json<Value>), AppError> {
    if let Some(token) = token_from_headers(&headers) {
        sqlx::query("DELETE FROM tokens WHERE token_hash = ?")
            .bind(token_hash(&token))
            .execute(&state.pool)
            .await?;
    }
    Ok((clear_session_cookie(jar), Json(json!({ "ok": true }))))
}

async fn me(State(state): State<AppState>, user: AuthUser) -> Result<Json<User>, AppError> {
    Ok(Json(fetch_user(&state.pool, &user.id).await?))
}

async fn list_photos(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    let photos = if user.is_admin() {
        sqlx::query_as::<_, Photo>(
            "SELECT id, user_id, album_id, filename, path, mime, size, width, height, created_at
             FROM photos ORDER BY created_at DESC",
        )
        .fetch_all(&state.pool)
        .await?
    } else {
        sqlx::query_as::<_, Photo>(
            "SELECT id, user_id, album_id, filename, path, mime, size, width, height, created_at
             FROM photos WHERE user_id = ? ORDER BY created_at DESC",
        )
        .bind(&user.id)
        .fetch_all(&state.pool)
        .await?
    };
    Ok(Json(json!({ "data": photos })))
}

async fn get_photo(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Photo>, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    if photo.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    Ok(Json(photo))
}

async fn upload_photo(
    State(state): State<AppState>,
    user: AuthUser,
    mut multipart: Multipart,
) -> Result<Json<Photo>, AppError> {
    let mut uploaded = None;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|error| AppError::bad_request(error.to_string()))?
    {
        if field.name() != Some("file") {
            continue;
        }
        let filename = field.file_name().unwrap_or("upload.bin").to_string();
        let mime = field
            .content_type()
            .map(ToString::to_string)
            .unwrap_or_else(|| "application/octet-stream".to_string());
        let bytes = field
            .bytes()
            .await
            .map_err(|error| AppError::bad_request(error.to_string()))?;
        if bytes.len() > 64 * 1024 * 1024 {
            return Err(AppError::bad_request("file is larger than 64 MB"));
        }
        let id = Uuid::new_v4().to_string();
        let extension = Path::new(&filename)
            .extension()
            .and_then(|value| value.to_str())
            .filter(|value| {
                value
                    .chars()
                    .all(|character| character.is_ascii_alphanumeric())
            })
            .unwrap_or("bin")
            .to_string();
        let relative_path = format!("{}/{}.{}", user.id, id, extension);
        let full_path = state.config.upload_dir.join(&relative_path);
        if let Some(parent) = full_path.parent() {
            fs::create_dir_all(parent).await?;
        }
        fs::write(&full_path, &bytes).await?;
        let photo = Photo {
            id,
            user_id: user.id.clone(),
            album_id: None,
            filename,
            path: relative_path,
            mime,
            size: bytes.len() as i64,
            width: None,
            height: None,
            created_at: now(),
        };
        sqlx::query(
            "INSERT INTO photos
             (id, user_id, album_id, filename, path, mime, size, width, height, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&photo.id)
        .bind(&photo.user_id)
        .bind(&photo.album_id)
        .bind(&photo.filename)
        .bind(&photo.path)
        .bind(&photo.mime)
        .bind(photo.size)
        .bind(photo.width)
        .bind(photo.height)
        .bind(&photo.created_at)
        .execute(&state.pool)
        .await?;
        uploaded = Some(photo);
        break;
    }
    uploaded
        .map(Json)
        .ok_or_else(|| AppError::bad_request("multipart field 'file' is required"))
}

async fn delete_photo(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    if photo.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    sqlx::query("DELETE FROM photos WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    let full_path = state.config.upload_dir.join(&photo.path);
    if fs::try_exists(&full_path).await.unwrap_or(false) {
        fs::remove_file(full_path).await?;
    }
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn list_albums(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    let albums = sqlx::query_as::<_, Album>(
        "SELECT id, user_id, name, created_at FROM albums
         WHERE user_id = ? ORDER BY created_at DESC",
    )
    .bind(&user.id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": albums })))
}

async fn create_album(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<AlbumRequest>,
) -> Result<Json<Album>, AppError> {
    let name = request.name.trim();
    if name.is_empty() {
        return Err(AppError::bad_request("album name is required"));
    }
    let album = Album {
        id: Uuid::new_v4().to_string(),
        user_id: user.id,
        name: name.to_string(),
        created_at: now(),
    };
    sqlx::query("INSERT INTO albums (id, user_id, name, created_at) VALUES (?, ?, ?, ?)")
        .bind(&album.id)
        .bind(&album.user_id)
        .bind(&album.name)
        .bind(&album.created_at)
        .execute(&state.pool)
        .await?;
    Ok(Json(album))
}

async fn create_share(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<ShareRequest>,
) -> Result<Json<Value>, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&request.photo_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    if photo.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let share = Share {
        id: Uuid::new_v4().to_string(),
        photo_id: photo.id,
        token: crate::auth::new_token(),
        expires_at: request.expires_at,
        created_at: now(),
    };
    sqlx::query(
        "INSERT INTO shares (id, photo_id, token, expires_at, created_at)
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(&share.id)
    .bind(&share.photo_id)
    .bind(&share.token)
    .bind(&share.expires_at)
    .bind(&share.created_at)
    .execute(&state.pool)
    .await?;
    let url = format!(
        "{}/api/v2/shares/{}",
        state.config.public_base_url, share.token
    );
    Ok(Json(json!({ "share": share, "url": url })))
}

async fn get_share(
    State(state): State<AppState>,
    AxumPath(token): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let share = sqlx::query_as::<_, Share>(
        "SELECT id, photo_id, token, expires_at, created_at FROM shares WHERE token = ?",
    )
    .bind(&token)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("share not found"))?;
    if let Some(expires_at) = &share.expires_at {
        if expires_at < &now() {
            return Err(AppError::not_found("share expired"));
        }
    }
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&share.photo_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    let url = format!("{}/uploads/{}", state.config.public_base_url, photo.path);
    Ok(Json(json!({ "share": share, "photo": photo, "url": url })))
}

async fn admin_overview(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let users = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM users")
        .fetch_one(&state.pool)
        .await?;
    let photos = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM photos")
        .fetch_one(&state.pool)
        .await?;
    let albums = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM albums")
        .fetch_one(&state.pool)
        .await?;
    let shares = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM shares")
        .fetch_one(&state.pool)
        .await?;
    Ok(Json(json!({
        "users": users,
        "photos": photos,
        "albums": albums,
        "shares": shares
    })))
}

async fn admin_settings(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let rows = sqlx::query_as::<_, (String, String)>("SELECT key, value FROM settings")
        .fetch_all(&state.pool)
        .await?;
    let settings: HashMap<String, String> = rows.into_iter().collect();
    Ok(Json(json!({ "data": settings })))
}

async fn update_settings(
    State(state): State<AppState>,
    user: AuthUser,
    Json(settings): Json<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    for (key, value) in &settings {
        sqlx::query(
            "INSERT INTO settings (key, value, updated_at) VALUES (?, ?, ?)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        )
        .bind(key)
        .bind(value)
        .bind(now())
        .execute(&state.pool)
        .await?;
    }
    Ok(Json(json!({ "ok": true, "data": settings })))
}
