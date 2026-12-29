use crate::auth::{
    clear_session_cookie, hash_password, issue_token, new_token, session_cookie,
    token_from_headers, token_hash, verify_password, AuthUser, OptionalAuthUser,
};
use crate::error::AppError;
use crate::license;
use crate::models::{
    AiDriver, AiTask, AiTaskRequest, Album, AlbumGrantResponse, AlbumPasswordRequest,
    AlbumPhotosRequest, AlbumRequest, AlbumTagsRequest, AlbumUnlockResponse, AlbumUpdateRequest,
    AssignGroupRequest, AuthResponse, AutoDeleteRequest, CapacityRequest, ContentRequest, Coupon,
    CouponRedemption, CouponRequest, DriverRequest, EmailRequest, ExploreQuery, ExportRequest,
    Feedback, Group, GroupRequest, InstallRequest, Job, JobQuery, LoginRequest, MailDriver, Notice,
    Notification, NotificationRequest, OAuthBind, OAuthBindRequest, OAuthProvider, Order,
    OrderPayment, OrderQuery, OrderRequest, Page, PageRequest, PasswordRequest, PayRequest,
    PaymentCallbackRequest, PaymentDriver, PhoneRequest, Photo, PhotoExport, PhotoIdsRequest,
    PhotoQuery, PhotoTrash, PhotoUpdateRequest, Plan, PlanRequest, ProcessRequest, ProfileRequest,
    ReasonRequest, RegisterRequest, Report, ReportRequest, ResetPasswordRequest, RoleRequest,
    ScanDriver, ScanTask, Share, ShareRequest, SmsCodeRequest, SmsDriver, StatusRequest,
    StorageDriver, Tag, TagRequest, TextRequest, Theme, ThemeRequest, Ticket, TicketReply,
    TicketRequest, TokenInfo, User, UserCapacity, UserSettingRequest, UserSettings,
    VerificationCodeRequest,
};
use crate::rate_limit::RateLimitDecision;
use crate::state::{AppState, DbPool};
use axum::body::Bytes;
use axum::extract::{
    ConnectInfo, DefaultBodyLimit, Multipart, Path as AxumPath, Query, Request, State,
};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use axum_extra::extract::cookie::CookieJar;
use chrono::{Duration, SecondsFormat, Utc};
use rand::Rng;
use redis::AsyncCommands;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{Any, FromRow, QueryBuilder, Transaction};
use std::collections::HashMap;
use std::io::Cursor;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex as StdMutex, OnceLock, Weak};
use tower_http::cors::{AllowHeaders, CorsLayer};
use tower_http::trace::TraceLayer;
use uuid::Uuid;

const MAX_UPLOAD_BYTES: usize = 64 * 1024 * 1024;
const DEFAULT_USER_CAPACITY_BYTES: i64 = 1024 * 1024 * 1024;
const GUEST_CAPACITY_BYTES: i64 = 64 * 1024 * 1024;
const ALBUM_GRANT_HEADER: &str = "x-album-grant";

type PaymentCheckoutLock = tokio::sync::Mutex<()>;
type PaymentCheckoutLocks = StdMutex<HashMap<(String, String), Weak<PaymentCheckoutLock>>>;

static PAYMENT_CHECKOUT_LOCKS: OnceLock<PaymentCheckoutLocks> = OnceLock::new();

fn payment_checkout_lock(order_id: &str, provider: &str) -> Arc<PaymentCheckoutLock> {
    let locks = PAYMENT_CHECKOUT_LOCKS.get_or_init(|| StdMutex::new(HashMap::new()));
    let mut locks = locks
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    locks.retain(|_, lock| lock.strong_count() > 0);
    let key = (order_id.to_string(), provider.to_string());
    if let Some(lock) = locks.get(&key).and_then(|lock| lock.upgrade()) {
        return lock;
    }
    let lock = Arc::new(tokio::sync::Mutex::new(()));
    locks.insert(key, Arc::downgrade(&lock));
    lock
}

#[derive(Debug, FromRow)]
struct UserWithPassword {
    id: String,
    email: String,
    name: String,
    role: String,
    password_hash: String,
    created_at: String,
}

#[derive(Debug, FromRow)]
struct AlbumWithPassword {
    id: String,
    user_id: String,
    password_hash: Option<String>,
}

fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn is_mysql(state: &AppState) -> bool {
    state.config.database_url.starts_with("mysql://")
        || state.config.database_url.starts_with("mariadb://")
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

async fn user_count(pool: &DbPool) -> Result<i64, AppError> {
    Ok(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM users")
        .fetch_one(pool)
        .await?)
}

async fn fetch_user(pool: &DbPool, id: &str) -> Result<User, AppError> {
    sqlx::query_as::<_, User>("SELECT id, email, name, role, created_at FROM users WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AppError::not_found("user not found"))
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/ready", get(ready))
        .route("/api/v1/strategies", get(v1_strategies))
        .route(
            "/api/v1/upload",
            post(v1_upload).layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES)),
        )
        .route("/api/v1/images/tokens", post(v1_image_tokens))
        .route("/api/v1/images", get(v1_images))
        .route(
            "/api/v1/images/{key}",
            axum::routing::delete(v1_delete_image),
        )
        .route("/api/v1/albums", get(v1_albums))
        .route(
            "/api/v1/albums/{id}",
            axum::routing::delete(v1_delete_album),
        )
        .route("/api/v1/profile", get(v1_profile))
        .route("/api/v2", get(service_info))
        .route("/api/v2/openapi.json", get(openapi_v2))
        .route("/api/v3/openapi.json", get(openapi_v3))
        .route("/api/v2/check-installation", get(install_status))
        .route("/api/v2/license", get(license_status))
        .route("/api/v2/qrcode", get(public_qrcode))
        .route("/api/v2/captcha", get(public_captcha))
        .route("/api/v2/stat", get(public_settings))
        .route("/api/v2/configs", get(public_settings))
        .route("/api/v2/stat/{key}", get(public_settings))
        .route("/api/v2/group", get(public_group))
        .route(
            "/api/v2/upload",
            post(public_upload).layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES)),
        )
        .route("/api/v2/changelog", get(changelog))
        .route("/api/v2/token_permissions", get(permissions))
        .route("/api/v2/license/status", get(license_status))
        .route("/api/v2/settings/public", get(public_settings))
        .route("/api/v2/install/status", get(install_status))
        .route("/api/v2/install", post(install))
        .route("/api/v2/auth/register", post(register))
        .route("/api/v2/auth/login", post(login))
        .route("/api/v2/auth/logout", post(logout))
        .route("/api/v2/auth/code", post(send_code))
        .route("/api/v2/auth/sms-code", post(send_sms_code))
        .route("/api/v2/auth/reset-password", post(reset_password))
        .route("/api/v2/mail/send", post(send_code))
        .route("/api/v2/sms/send", post(send_sms_code))
        .route("/api/v2/mail/reset_password", post(reset_password))
        .route("/api/v2/sms/reset_password", post(reset_password))
        .route("/api/v2/oauth/callback", get(oauth_callback))
        .route("/api/v2/oauth/rainbow/callback", get(oauth_callback))
        .route("/api/v2/oauth/{id}/redirect", get(oauth_redirect))
        .route("/api/v2/oauth/{id}/login", post(oauth_login))
        .route("/api/v2/oauth/binds", get(list_oauth_binds))
        .route("/api/v2/oauth/{id}/bind", post(bind_oauth))
        .route(
            "/api/v2/oauth/{id}/unbind",
            axum::routing::delete(unbind_oauth),
        )
        .route("/api/v2/user/me", get(me).put(update_me))
        .route("/api/v2/user/profile", get(me).post(update_me))
        .route(
            "/api/v2/user/setting",
            get(get_user_setting).post(update_user_setting),
        )
        .route(
            "/api/v2/user/background",
            post(set_user_background).delete(clear_user_background),
        )
        .route("/api/v2/user/bind_phone", post(bind_phone))
        .route("/api/v2/user/bind_email", post(bind_email))
        .route("/api/v2/user/password", post(change_password))
        .route(
            "/api/v2/user/tokens",
            get(list_tokens).post(create_user_token),
        )
        .route("/api/v2/user/tokens/permissions", get(permissions))
        .route(
            "/api/v2/user/tokens/{id}",
            get(get_token).delete(revoke_token),
        )
        .route(
            "/api/v2/user/photos",
            get(list_photos).delete(delete_photos),
        )
        .route(
            "/api/v2/user/photos/update",
            axum::routing::put(legacy_update_photos),
        )
        .route("/api/v2/user/photos/rehandle", post(legacy_rehandle_photos))
        .route(
            "/api/v2/user/photos/rehandle-status",
            get(legacy_rehandle_status),
        )
        .route(
            "/api/v2/user/photos/upload",
            post(upload_photo).layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES)),
        )
        .route("/api/v2/user/photos/{id}/process", post(process_photo))
        .route(
            "/api/v2/user/photos/{id}/auto-delete",
            post(schedule_auto_delete),
        )
        .route(
            "/api/v2/user/photos/{id}",
            get(get_photo).put(update_photo).delete(delete_photo),
        )
        .route(
            "/api/v2/user/photos/{id}/thumbnail",
            get(user_photo_thumbnail),
        )
        .route(
            "/api/v2/user/photos/{id}/download",
            get(user_photo_download),
        )
        .route("/api/v2/user/photos/{id}/ai-tasks", get(photo_ai_tasks))
        .route("/api/v2/user/photos/{id}/scan-tasks", get(photo_scan_tasks))
        .route("/api/v2/user/photos/{id}/shares", get(photo_shares))
        .route("/api/v2/user/photos/{id}/likes", get(user_photo_likes))
        .route("/api/v2/user/photos/{id}/file", get(photo_file))
        .route(
            "/api/v2/user/photos/{id}/private-url",
            post(create_photo_private_url),
        )
        .route(
            "/api/v2/user/photos/{id}/tags",
            post(legacy_attach_photo_tags).delete(legacy_remove_photo_tags),
        )
        .route("/api/v2/user/albums", get(list_albums).post(create_album))
        .route(
            "/api/v2/user/albums/{id}",
            get(get_album).put(update_album).delete(delete_album),
        )
        .route(
            "/api/v2/user/albums/{id}/photos",
            get(list_album_photos)
                .post(add_album_photos)
                .delete(remove_album_photos),
        )
        .route(
            "/api/v2/user/albums/{id}/password",
            axum::routing::put(set_album_password).delete(clear_album_password),
        )
        .route(
            "/api/v2/user/albums/{id}/tags",
            post(attach_album_tags).delete(detach_album_tags),
        )
        .route("/api/v2/user/shares", get(list_shares).post(create_share))
        .route(
            "/api/v2/user/shares/{id}",
            get(get_share_by_id).put(update_share).delete(delete_share),
        )
        .route("/api/v2/user/stats", get(user_stats))
        .route("/api/v2/user/groups", get(user_groups))
        .route(
            "/api/v2/user/groups/{id}",
            axum::routing::delete(leave_user_group),
        )
        .route("/api/v2/user/capacities", get(user_capacities))
        .route(
            "/api/v2/user/capacities/{id}",
            axum::routing::delete(delete_user_capacity),
        )
        .route("/api/v2/notices", get(list_notices))
        .route("/api/v2/notices/{id}", get(get_notice))
        .route("/api/v2/pages", get(list_pages))
        .route("/api/v2/pages/{id}", get(get_page))
        .route(
            "/api/v2/user/feedback",
            get(list_feedback).post(create_feedback),
        )
        .route(
            "/api/v2/user/tickets",
            get(list_tickets).post(create_ticket),
        )
        .route(
            "/api/v2/user/tickets/{id}",
            get(get_ticket).delete(delete_own_ticket),
        )
        .route(
            "/api/v2/user/tickets/{id}/replies",
            get(list_ticket_replies).post(create_ticket_reply),
        )
        .route("/api/v2/user/tickets/{id}/reply", post(create_ticket_reply))
        .route(
            "/api/v2/user/tickets/{id}/close",
            axum::routing::put(close_ticket),
        )
        .route(
            "/api/v2/user/photos/{id}/like",
            post(like_photo).delete(unlike_photo),
        )
        .route("/api/v2/photos/{id}/likes", get(photo_likes))
        .route("/api/v2/photos/{id}", get(public_photo))
        .route("/api/v2/photos/{id}/unlock", post(unlock_photo))
        .route("/api/v2/photos/{id}/file", get(public_photo_file))
        .route("/api/v2/photos/{id}/thumbnail", get(public_photo_thumbnail))
        .route(
            "/api/v2/photos/{id}/tags",
            get(list_photo_tags).post(add_photo_tag),
        )
        .route(
            "/api/v2/photos/{id}/tags/{tag_id}",
            axum::routing::delete(remove_photo_tag),
        )
        .route("/api/v2/tags", get(list_tags))
        .route("/api/v2/user/photos/{id}/liked", get(photo_liked))
        .route("/api/v2/user/reports", post(create_report))
        .route("/api/v2/user/notifications", get(list_notifications))
        .route(
            "/api/v2/user/notifications/read-all",
            post(read_all_notifications),
        )
        .route(
            "/api/v2/user/notifications/unread-count",
            get(unread_notification_count),
        )
        .route(
            "/api/v2/user/notifications/{id}/read",
            post(read_notification),
        )
        .route(
            "/api/v2/user/notifications/{id}",
            get(get_notification).delete(delete_own_notification),
        )
        .route("/api/v2/upgrade/status", get(upgrade_status))
        .route("/api/v2/shares/{token}", get(get_share))
        .route("/api/v2/shares/{token}/file", get(share_file))
        .route("/api/v2/shares/{token}/photos", get(share_photos))
        .route("/api/v2/shares/{token}/report", post(share_report))
        .route("/api/v2/shares/{token}/like", post(share_like))
        .route(
            "/api/v2/shares/{token}/unlike",
            axum::routing::delete(share_unlike),
        )
        .route("/api/v2/explore/photos", get(explore_photos))
        .route("/api/v2/explore/photos/popular-tags", get(list_tags))
        .route("/api/v2/explore/photos/{id}", get(public_photo))
        .route("/api/v2/explore/photos/{id}/unlock", post(unlock_photo))
        .route("/api/v2/explore/photos/{id}/like", post(like_photo))
        .route(
            "/api/v2/explore/photos/{id}/unlike",
            axum::routing::delete(unlike_photo),
        )
        .route(
            "/api/v2/explore/photos/{id}/report",
            post(explore_photo_report),
        )
        .route("/api/v2/explore/users", get(explore_users))
        .route("/api/v2/explore/users/{username}", get(public_user))
        .route(
            "/api/v2/explore/users/{username}/photos",
            get(public_user_photos),
        )
        .route(
            "/api/v2/explore/users/{username}/albums",
            get(public_user_albums),
        )
        .route(
            "/api/v2/explore/users/{username}/report",
            post(explore_user_report),
        )
        .route("/api/v2/explore/albums", get(explore_albums))
        .route("/api/v2/explore/albums/{id}", get(public_album))
        .route(
            "/api/v2/explore/albums/{id}/photos",
            get(public_album_photos),
        )
        .route("/api/v2/explore/albums/{id}/unlock", post(unlock_album))
        .route(
            "/api/v2/explore/albums/{id}/report",
            post(explore_album_report),
        )
        .route("/api/v2/explore/albums/{id}/like", post(explore_album_like))
        .route(
            "/api/v2/explore/albums/{id}/unlike",
            axum::routing::delete(explore_album_unlike),
        )
        .route("/api/v2/users/{id}", get(public_user))
        .route("/api/v2/users/{id}/photos", get(public_user_photos))
        .route("/api/v2/users/{id}/albums", get(public_user_albums))
        .route("/api/v2/albums/{id}", get(public_album))
        .route("/api/v2/albums/{id}/photos", get(public_album_photos))
        .route("/api/v2/albums/{id}/unlock", post(unlock_album))
        .route("/api/v2/user/jobs", get(list_jobs))
        .route("/api/v2/user/photos/{id}/ai", post(create_ai_task))
        .route("/api/v2/user/photos/{id}/scan", post(create_scan_task))
        .route("/api/v2/user/ai-tasks", get(list_ai_tasks))
        .route("/api/v2/user/ai/drivers", get(public_ai_drivers))
        .route("/api/v2/user/ai/enhance", post(legacy_ai_enhance))
        .route("/api/v2/user/ai/tags", post(legacy_ai_tags))
        .route("/api/v2/user/ai/description", post(legacy_ai_description))
        .route("/api/v2/user/ai/tasks", get(list_ai_tasks))
        .route("/api/v2/user/ai/tasks/{id}", get(get_user_ai_task))
        .route("/api/v2/user/ai-tasks/{id}", get(get_user_ai_task))
        .route("/api/v2/user/scan-tasks", get(list_scan_tasks))
        .route("/api/v2/user/scan-tasks/{id}", get(get_user_scan_task))
        .route(
            "/api/v2/user/exports",
            get(list_exports).post(create_export),
        )
        .route("/api/v2/user/exports/{id}", get(get_user_export))
        .route("/api/v2/user/exports/{id}/download", get(download_export))
        .route("/api/v2/themes", get(list_themes))
        .route("/api/v2/themes/{id}", get(get_theme))
        .route(
            "/internal/v1/admin/themes",
            get(admin_themes).post(create_theme),
        )
        .route("/internal/v1/admin/themes/import", post(create_theme))
        .route("/internal/v1/admin/themes/{id}/export", get(export_theme))
        .route(
            "/internal/v1/admin/themes/{id}",
            axum::routing::delete(delete_theme),
        )
        .route("/api/v2/plans", get(list_plans))
        .route("/api/v2/plans/{id}", get(get_public_plan))
        .route(
            "/internal/v1/admin/plans",
            get(admin_plans).post(create_plan),
        )
        .route(
            "/internal/v1/admin/plans/{id}",
            get(get_plan).put(update_plan).delete(delete_plan),
        )
        .route("/api/v2/user/orders", get(list_orders).post(create_order))
        .route(
            "/api/v2/user/orders/{id}",
            get(get_order).delete(delete_own_order),
        )
        .route("/api/v2/user/orders/preview", post(preview_order))
        .route("/api/v2/user/orders/{id}/pay", post(pay_order))
        .route(
            "/api/v2/user/orders/{id}/cancel",
            post(cancel_order).put(cancel_order),
        )
        .route("/api/v2/payments/callback", post(payment_callback))
        .route(
            "/api/v2/payment/callback/{id}/{out_trade_no}",
            get(payment_callback_compat).post(payment_callback_compat),
        )
        .route(
            "/api/v2/payment/callback/{id}",
            post(payment_callback_provider),
        )
        .route(
            "/api/v2/user/orders/{id}/payments",
            get(list_order_payments),
        )
        .route("/api/v3/me", get(me))
        .route("/internal/v1/admin/overview", get(admin_overview))
        .route("/internal/v1/admin/stats", get(admin_stats))
        .route("/internal/v1/admin/users", get(admin_users))
        .route(
            "/internal/v1/admin/users/{id}",
            get(admin_user).delete(delete_user),
        )
        .route(
            "/internal/v1/admin/users/{id}/role",
            axum::routing::put(update_user_role),
        )
        .route(
            "/internal/v1/admin/groups",
            get(admin_groups).post(create_group),
        )
        .route(
            "/internal/v1/admin/groups/{id}",
            get(get_group).put(update_group).delete(delete_group),
        )
        .route("/internal/v1/admin/groups/{id}/users", get(group_users))
        .route(
            "/internal/v1/admin/users/{id}/groups",
            get(admin_user_groups).post(assign_group),
        )
        .route(
            "/internal/v1/admin/users/{id}/groups/{group_id}",
            axum::routing::delete(remove_user_group),
        )
        .route(
            "/internal/v1/admin/users/{id}/capacity",
            get(admin_user_capacity).put(set_capacity),
        )
        .route("/internal/v1/admin/capacities", get(admin_capacities))
        .route(
            "/internal/v1/admin/oauth-providers",
            get(admin_oauth_providers).post(create_oauth_provider),
        )
        .route(
            "/internal/v1/admin/oauth-providers/{id}",
            get(get_oauth_provider)
                .put(update_oauth_provider)
                .delete(delete_oauth_provider),
        )
        .route("/internal/v1/admin/photos", get(admin_photos))
        .route(
            "/internal/v1/admin/photos/{id}",
            get(get_photo).delete(admin_delete_photo),
        )
        .route("/internal/v1/admin/photo-trash", get(admin_photo_trash))
        .route(
            "/internal/v1/admin/photo-trash/{id}/restore",
            post(restore_trashed_photo),
        )
        .route(
            "/internal/v1/admin/photo-trash/{id}",
            axum::routing::delete(purge_trashed_photo),
        )
        .route("/internal/v1/admin/albums", get(admin_albums))
        .route(
            "/internal/v1/admin/albums/{id}",
            get(get_album).delete(delete_album),
        )
        .route("/internal/v1/admin/shares", get(admin_shares))
        .route(
            "/internal/v1/admin/shares/{id}",
            axum::routing::delete(admin_delete_share),
        )
        .route("/internal/v1/admin/orders", get(admin_orders))
        .route(
            "/internal/v1/admin/orders/{id}",
            get(admin_order).put(update_order_status),
        )
        .route("/internal/v1/admin/orders/{id}/cancel", post(cancel_order))
        .route("/internal/v1/admin/orders/{id}/refund", post(refund_order))
        .route(
            "/internal/v1/admin/orders/{id}/payments",
            get(admin_order_payments),
        )
        .route("/internal/v1/admin/payments", get(admin_payments))
        .route("/internal/v1/admin/ai-tasks", get(admin_ai_tasks))
        .route("/internal/v1/admin/ai-tasks/{id}", get(admin_ai_task))
        .route(
            "/internal/v1/admin/ai-tasks/{id}/retry",
            post(retry_ai_task),
        )
        .route("/internal/v1/admin/scan-tasks", get(admin_scan_tasks))
        .route("/internal/v1/admin/scan-tasks/{id}", get(admin_scan_task))
        .route(
            "/internal/v1/admin/scan-tasks/{id}/retry",
            post(retry_scan_task),
        )
        .route("/internal/v1/admin/exports", get(admin_exports))
        .route("/internal/v1/admin/exports/{id}", get(admin_export))
        .route("/internal/v1/admin/exports/{id}/retry", post(retry_export))
        .route(
            "/internal/v1/admin/exports/{id}/download",
            get(download_export),
        )
        .route(
            "/internal/v1/admin/exports/{id}",
            axum::routing::delete(delete_export),
        )
        .route("/internal/v1/admin/tickets", get(admin_tickets))
        .route(
            "/internal/v1/admin/tickets/{id}/replies",
            post(create_ticket_reply),
        )
        .route(
            "/internal/v1/admin/tickets/{id}/status",
            axum::routing::put(update_ticket_status),
        )
        .route(
            "/internal/v1/admin/tickets/{id}",
            axum::routing::delete(delete_ticket),
        )
        .route("/internal/v1/admin/feedback", get(admin_feedback))
        .route(
            "/internal/v1/admin/feedback/{id}",
            axum::routing::delete(delete_feedback),
        )
        .route(
            "/internal/v1/admin/feedback/{id}/status",
            axum::routing::put(update_feedback_status),
        )
        .route("/internal/v1/admin/reports", get(admin_reports))
        .route(
            "/internal/v1/admin/reports/{id}",
            axum::routing::delete(delete_report),
        )
        .route(
            "/internal/v1/admin/reports/{id}/status",
            axum::routing::put(update_report_status),
        )
        .route("/internal/v1/admin/tags", get(admin_tags))
        .route(
            "/internal/v1/admin/tags/{id}",
            axum::routing::delete(delete_tag),
        )
        .route("/internal/v1/admin/jobs", get(admin_jobs))
        .route("/internal/v1/admin/jobs/{id}", get(admin_job))
        .route("/internal/v1/admin/jobs/{id}/retry", post(retry_job))
        .route("/internal/v1/admin/notices", post(create_notice))
        .route("/internal/v1/admin/notices", get(admin_notices))
        .route(
            "/internal/v1/admin/notices/{id}",
            axum::routing::delete(delete_notice),
        )
        .route("/internal/v1/admin/pages", post(create_page))
        .route("/internal/v1/admin/pages", get(admin_pages))
        .route(
            "/internal/v1/admin/pages/{id}",
            axum::routing::delete(delete_page),
        )
        .route(
            "/internal/v1/admin/notifications",
            get(admin_notifications).post(create_notification),
        )
        .route(
            "/internal/v1/admin/notifications/{id}",
            axum::routing::delete(delete_notification),
        )
        .route(
            "/internal/v1/admin/upgrade/probe",
            post(create_upgrade_probe),
        )
        .route(
            "/internal/v1/admin/upgrade/download",
            post(create_upgrade_download),
        )
        .route("/internal/v1/admin/upgrade/manifest", get(upgrade_manifest))
        .route(
            "/internal/v1/admin/storage-drivers",
            get(admin_storage_drivers).post(create_storage_driver),
        )
        .route(
            "/internal/v1/admin/storage-drivers/{id}",
            axum::routing::put(update_storage_driver).delete(delete_storage_driver),
        )
        .route(
            "/internal/v1/admin/ai-drivers",
            get(admin_ai_drivers).post(create_ai_driver),
        )
        .route(
            "/internal/v1/admin/ai-drivers/{id}",
            axum::routing::put(update_ai_driver).delete(delete_ai_driver),
        )
        .route(
            "/internal/v1/admin/payment-drivers",
            get(admin_payment_drivers).post(create_payment_driver),
        )
        .route(
            "/internal/v1/admin/payment-drivers/{id}",
            axum::routing::put(update_payment_driver).delete(delete_payment_driver),
        )
        .route(
            "/internal/v1/admin/coupons",
            get(admin_coupons).post(create_coupon),
        )
        .route(
            "/internal/v1/admin/coupons/{id}",
            get(get_coupon).delete(delete_coupon),
        )
        .route(
            "/internal/v1/admin/coupons/{id}/redemptions",
            get(admin_coupon_redemptions),
        )
        .route(
            "/internal/v1/admin/mail-drivers",
            get(admin_mail_drivers).post(create_mail_driver),
        )
        .route(
            "/internal/v1/admin/mail-drivers/{id}",
            axum::routing::put(update_mail_driver).delete(delete_mail_driver),
        )
        .route(
            "/internal/v1/admin/sms-drivers",
            get(admin_sms_drivers).post(create_sms_driver),
        )
        .route(
            "/internal/v1/admin/sms-drivers/{id}",
            axum::routing::put(update_sms_driver).delete(delete_sms_driver),
        )
        .route(
            "/internal/v1/admin/scan-drivers",
            get(admin_scan_drivers).post(create_scan_driver),
        )
        .route(
            "/internal/v1/admin/scan-drivers/{id}",
            axum::routing::put(update_scan_driver).delete(delete_scan_driver),
        )
        .route(
            "/internal/v1/admin/settings",
            get(admin_settings).put(update_settings),
        )
        .route("/uploads/{*path}", get(public_storage_file))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            rate_limit_middleware,
        ))
        .layer(cors_layer(&state.config.cors_origins))
        .layer(TraceLayer::new_for_http())
        .layer(middleware::from_fn(json_accept_compat))
        .with_state(state)
}

fn client_key(request: &Request, trusted_proxies: &[IpAddr]) -> String {
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|connect| connect.0.ip());
    client_key_from_parts(peer, request.headers(), trusted_proxies)
}

fn client_key_from_parts(
    peer: Option<IpAddr>,
    headers: &HeaderMap,
    trusted_proxies: &[IpAddr],
) -> String {
    let Some(peer) = peer else {
        return "unknown".to_string();
    };
    if !trusted_proxies.contains(&peer) {
        return peer.to_string();
    }

    if let Some(forwarded) = headers
        .get("x-forwarded-for")
        .and_then(|value| value.to_str().ok())
    {
        let hops = forwarded
            .split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| value.parse::<IpAddr>())
            .collect::<Result<Vec<_>, _>>();
        let Ok(hops) = hops else {
            return peer.to_string();
        };
        if hops.is_empty() {
            return peer.to_string();
        }
        let mut client = peer;
        for hop in hops.into_iter().rev() {
            client = hop;
            if !trusted_proxies.contains(&hop) {
                break;
            }
        }
        return client.to_string();
    }

    if let Some(real_ip) = headers
        .get("x-real-ip")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<IpAddr>().ok())
    {
        return real_ip.to_string();
    }
    peer.to_string()
}

fn set_rate_limit_headers(response: &mut Response, decision: RateLimitDecision) {
    let headers = response.headers_mut();
    for (name, value) in [
        ("x-ratelimit-limit", decision.limit.to_string()),
        ("x-ratelimit-remaining", decision.remaining.to_string()),
        (
            "x-ratelimit-reset",
            decision.reset_after.as_secs().max(1).to_string(),
        ),
    ] {
        if let Ok(value) = HeaderValue::from_str(&value) {
            headers.insert(name, value);
        }
    }
}

async fn rate_limit_middleware(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path();
    if state.config.rate_limit_per_minute == 0
        || !(path.starts_with("/api/") || path.starts_with("/internal/"))
    {
        return next.run(request).await;
    }

    let decision = state
        .rate_limiter
        .check(&client_key(&request, &state.config.trusted_proxies));
    if !decision.allowed {
        let mut response = (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({ "message": "rate limit exceeded" })),
        )
            .into_response();
        if let Ok(value) = HeaderValue::from_str(&decision.reset_after.as_secs().max(1).to_string())
        {
            response.headers_mut().insert(header::RETRY_AFTER, value);
        }
        set_rate_limit_headers(&mut response, decision);
        return response;
    }

    let mut response = next.run(request).await;
    set_rate_limit_headers(&mut response, decision);
    response
}

fn cors_layer(origins: &[String]) -> CorsLayer {
    let allowed_origins = origins
        .iter()
        .filter_map(|origin| origin.parse::<HeaderValue>().ok())
        .collect::<Vec<_>>();
    CorsLayer::new()
        .allow_credentials(true)
        .allow_origin(allowed_origins)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers(AllowHeaders::mirror_request())
}

async fn json_accept_compat(mut request: Request, next: Next) -> Response {
    if request.uri().path().starts_with("/api/") {
        ensure_json_accept(request.headers_mut());
    }
    next.run(request).await
}

fn ensure_json_accept(headers: &mut HeaderMap) {
    let accepts_json = headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .map(|value| {
            value.split(',').any(|part| {
                let media_type = part.split(';').next().unwrap_or("").trim();
                media_type.eq_ignore_ascii_case("application/json") || media_type.ends_with("+json")
            })
        })
        .unwrap_or(false);
    if !accepts_json {
        headers.insert(header::ACCEPT, HeaderValue::from_static("application/json"));
    }
}

fn legacy_photo(photo: Photo, public_base_url: &str) -> Value {
    let url = format!(
        "{}/uploads/{}",
        public_base_url.trim_end_matches('/'),
        photo.path
    );
    let extension = Path::new(&photo.path)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("");
    let filename = photo.filename.clone();
    let date = photo.created_at.clone();
    json!({
        "key": photo.id,
        "name": filename,
        "pathname": photo.path,
        "origin_name": filename,
        "size": photo.size,
        "mimetype": photo.mime,
        "extension": extension,
        "md5": "",
        "sha1": "",
        "width": photo.width,
        "height": photo.height,
        "links": {
            "url": url,
            "html": format!("<img src=\"{url}\" alt=\"{filename}\" title=\"{filename}\" />"),
            "bbcode": format!("[img]{url}[/img]"),
            "markdown": format!("![{filename}]({url})"),
            "markdown_with_link": format!("[![{filename}]({url})]({url})"),
            "thumbnail_url": photo.thumbnail_path.as_ref().map(|path| {
                format!("{}/uploads/{}", public_base_url.trim_end_matches('/'), path)
            }),
            "delete_url": ""
        },
        "human_date": date,
        "date": date
    })
}

async fn v1_strategies(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let drivers = sqlx::query_as::<_, StorageDriver>(
        "SELECT id, name, driver, config, enabled, created_at
         FROM storage_drivers WHERE enabled = 1 ORDER BY created_at ASC",
    )
    .fetch_all(&state.pool)
    .await?;
    let mut strategies: Vec<Value> = drivers
        .into_iter()
        .map(|driver| json!({ "id": driver.id, "name": driver.name }))
        .collect();
    if strategies.is_empty() {
        strategies.push(json!({ "id": "local", "name": "Local" }));
    }
    Ok(Json(json!({
        "status": true,
        "message": "success",
        "data": { "strategies": strategies }
    })))
}

async fn v1_upload(
    State(state): State<AppState>,
    user: AuthUser,
    multipart: Multipart,
) -> Result<Json<Value>, AppError> {
    let public_base_url = state.config.public_base_url.clone();
    let Json(photo) = upload_photo(State(state), user, multipart).await?;
    Ok(Json(json!({
        "status": true,
        "message": "上传成功",
        "data": legacy_photo(photo, &public_base_url)
    })))
}

async fn v1_image_tokens(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let num = request
        .get("num")
        .and_then(Value::as_u64)
        .ok_or_else(|| AppError::bad_request("num is required"))?;
    let seconds = request
        .get("seconds")
        .and_then(Value::as_u64)
        .ok_or_else(|| AppError::bad_request("seconds is required"))?;
    if !(1..=100).contains(&num) {
        return Err(AppError::bad_request("num must be between 1 and 100"));
    }
    if seconds > 2_626_560 {
        return Err(AppError::bad_request("seconds must not exceed 2626560"));
    }
    let expires_at =
        (Utc::now() + Duration::seconds(seconds as i64)).to_rfc3339_opts(SecondsFormat::Secs, true);
    let mut tokens = Vec::with_capacity(num as usize);
    for _ in 0..num {
        let token = new_token();
        sqlx::query(
            "INSERT INTO tokens (token_hash, user_id, expires_at, created_at)
             VALUES (?, ?, ?, ?)",
        )
        .bind(token_hash(&token))
        .bind(&user.id)
        .bind(&expires_at)
        .bind(now())
        .execute(&state.pool)
        .await?;
        tokens.push(json!({ "token": token, "expired_at": expires_at }));
    }
    Ok(Json(json!({
        "status": true,
        "message": "生成成功",
        "data": { "tokens": tokens }
    })))
}

async fn v1_images(
    State(state): State<AppState>,
    user: AuthUser,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let page = query
        .get("page")
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(1)
        .max(1);
    let per_page = 40_i64;
    let offset = (page - 1) * per_page;
    let mut builder = QueryBuilder::<sqlx::Any>::new(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE user_id = ",
    );
    builder.push_bind(&user.id);
    if let Some(album_id) = query.get("album_id").filter(|value| !value.is_empty()) {
        builder.push(" AND album_id = ");
        builder.push_bind(album_id);
    }
    if let Some(search) = query.get("q").filter(|value| !value.trim().is_empty()) {
        builder.push(" AND filename LIKE ");
        builder.push_bind(format!("%{}%", search.trim()));
    }
    builder.push(match query.get("order").map(String::as_str) {
        Some("earliest") => " ORDER BY created_at ASC",
        Some("utmost") => " ORDER BY size DESC",
        Some("least") => " ORDER BY size ASC",
        _ => " ORDER BY created_at DESC",
    });
    builder.push(" LIMIT ");
    builder.push_bind(per_page);
    builder.push(" OFFSET ");
    builder.push_bind(offset);
    let photos = builder
        .build_query_as::<Photo>()
        .fetch_all(&state.pool)
        .await?;
    let total = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM photos WHERE user_id = ?")
        .bind(&user.id)
        .fetch_one(&state.pool)
        .await?;
    let data: Vec<Value> = photos
        .into_iter()
        .map(|photo| legacy_photo(photo, &state.config.public_base_url))
        .collect();
    Ok(Json(json!({
        "status": true,
        "message": "success",
        "data": {
            "current_page": page,
            "per_page": per_page,
            "total": total,
            "data": data
        }
    })))
}

async fn v1_delete_image(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(key): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let _ = delete_photo(State(state), user, AxumPath(key)).await?;
    Ok(Json(json!({
        "status": true,
        "message": "删除成功",
        "data": {}
    })))
}

async fn v1_albums(
    State(state): State<AppState>,
    user: AuthUser,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let albums = sqlx::query_as::<_, Album>(
        "SELECT id, user_id, name, created_at FROM albums
         WHERE user_id = ? ORDER BY created_at DESC",
    )
    .bind(&user.id)
    .fetch_all(&state.pool)
    .await?;
    let mut data = Vec::with_capacity(albums.len());
    for album in albums {
        if let Some(search) = query.get("q").filter(|value| !value.trim().is_empty()) {
            if !album
                .name
                .to_lowercase()
                .contains(&search.trim().to_lowercase())
            {
                continue;
            }
        }
        let image_num =
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM photos WHERE album_id = ?")
                .bind(&album.id)
                .fetch_one(&state.pool)
                .await?;
        data.push(json!({
            "id": album.id,
            "name": album.name,
            "intro": "",
            "image_num": image_num
        }));
    }
    Ok(Json(json!({
        "status": true,
        "message": "success",
        "data": { "data": data }
    })))
}

async fn v1_delete_album(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let _ = delete_album(State(state), user, AxumPath(id)).await?;
    Ok(Json(json!({
        "status": true,
        "message": "删除成功",
        "data": {}
    })))
}

async fn v1_profile(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    let account = fetch_user(&state.pool, &user.id).await?;
    let image_num = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM photos WHERE user_id = ?")
        .bind(&user.id)
        .fetch_one(&state.pool)
        .await?;
    let album_num = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM albums WHERE user_id = ?")
        .bind(&user.id)
        .fetch_one(&state.pool)
        .await?;
    let size =
        sqlx::query_scalar::<_, i64>("SELECT COALESCE(SUM(size), 0) FROM photos WHERE user_id = ?")
            .bind(&user.id)
            .fetch_one(&state.pool)
            .await?;
    let capacity = sqlx::query_scalar::<_, i64>(
        "SELECT COALESCE(capacity_bytes, 0) FROM user_capacities WHERE user_id = ?",
    )
    .bind(&user.id)
    .fetch_optional(&state.pool)
    .await?
    .unwrap_or(0);
    Ok(Json(json!({
        "status": true,
        "message": "success",
        "data": {
            "username": account.name,
            "name": account.name,
            "email": account.email,
            "avatar": "",
            "capacity": capacity,
            "size": size,
            "url": "",
            "image_num": image_num,
            "album_num": album_num,
            "registered_ip": ""
        }
    })))
}

async fn health(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "status": "ok",
        "service": "OneimgPro",
        "version": state.config.version
    }))
}

async fn ready(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let database = sqlx::query_scalar::<_, i64>("SELECT 1")
        .fetch_one(&state.pool)
        .await?;
    Ok(Json(json!({
        "ready": database == 1,
        "service": "OneimgPro",
        "database": "ok"
    })))
}

async fn changelog(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "current_version": state.config.version,
        "data": []
    }))
}

async fn permissions() -> Json<Value> {
    Json(json!({
        "data": [
            "upload",
            "manage-photos",
            "manage-albums",
            "manage-shares",
            "manage-orders",
            "manage-tickets"
        ]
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

fn openapi_document() -> Value {
    serde_json::from_str(include_str!("../../../contracts/openapi.json"))
        .unwrap_or_else(|_| json!({ "openapi": "3.1.0", "paths": {} }))
}

async fn openapi_v2() -> Json<Value> {
    Json(openapi_document())
}

async fn openapi_v3() -> Json<Value> {
    Json(openapi_document())
}

async fn license_status(State(state): State<AppState>) -> Json<license::LicenseStatus> {
    Json(license::status(&state.config))
}

async fn public_qrcode(State(state): State<AppState>) -> Json<Value> {
    let token = new_token();
    let expires_at = (Utc::now() + Duration::minutes(5)).to_rfc3339_opts(SecondsFormat::Secs, true);
    Json(json!({
        "data": {
            "token": token,
            "url": format!(
                "{}/login?qr={}",
                state.config.public_base_url.trim_end_matches('/'),
                token
            ),
            "expires_at": expires_at
        }
    }))
}

async fn public_captcha() -> Json<Value> {
    let code = rand::thread_rng().gen_range(100_000..=999_999).to_string();
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"120\" height=\"40\" viewBox=\"0 0 120 40\"><rect width=\"120\" height=\"40\" rx=\"6\" fill=\"#eef2ff\"/><text x=\"60\" y=\"27\" text-anchor=\"middle\" font-family=\"monospace\" font-size=\"22\" fill=\"#243b7a\">{code}</text></svg>"
    );
    Json(json!({
        "data": {
            "key": Uuid::new_v4().to_string(),
            "image": svg,
            "expires_in": 300
        }
    }))
}

async fn public_group(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let group = sqlx::query_as::<_, Group>(
        "SELECT id, name, permissions, created_at FROM `groups` ORDER BY created_at ASC LIMIT 1",
    )
    .fetch_optional(&state.pool)
    .await?;
    let data = if let Some(group) = group {
        let permissions: Value =
            serde_json::from_str(&group.permissions).unwrap_or_else(|_| json!({}));
        json!({
            "id": group.id,
            "name": group.name,
            "permissions": permissions
        })
    } else {
        json!({
            "id": "default",
            "name": "Default",
            "permissions": {
                "upload": true,
                "max_upload_size": 64 * 1024 * 1024,
                "allow_file_types": ["jpg", "jpeg", "png", "gif", "webp"]
            }
        })
    };
    Ok(Json(json!({ "data": data })))
}

async fn ensure_guest_user(state: &AppState) -> Result<String, AppError> {
    let existing =
        sqlx::query_scalar::<_, String>("SELECT id FROM users WHERE id = 'system-guest'")
            .fetch_optional(&state.pool)
            .await?;
    if existing.is_none() {
        if user_count(&state.pool).await? == 0 {
            return Err(AppError::bad_request(
                "authentication is required before installation",
            ));
        }
        let insert_sql = if is_mysql(state) {
            "INSERT IGNORE INTO users (id, email, name, password_hash, role, created_at)
             VALUES ('system-guest', 'system-guest@oneimg.local', 'Guest', '!', 'guest', ?)"
        } else {
            "INSERT OR IGNORE INTO users (id, email, name, password_hash, role, created_at)
             VALUES ('system-guest', 'system-guest@oneimg.local', 'Guest', '!', 'guest', ?)"
        };
        sqlx::query(insert_sql)
            .bind(now())
            .execute(&state.pool)
            .await?;
    }
    let id = sqlx::query_scalar::<_, String>("SELECT id FROM users WHERE id = 'system-guest'")
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::internal("guest user could not be created"))?;
    let capacity_sql = if is_mysql(state) {
        "INSERT IGNORE INTO user_capacities
         (user_id, capacity_bytes, used_bytes, expires_at, updated_at)
         VALUES (?, ?, (SELECT COALESCE(SUM(size), 0) FROM photos WHERE user_id = ?)
           + (SELECT COALESCE(SUM(size), 0) FROM photo_trash WHERE user_id = ?)
           + (SELECT COALESCE(SUM(size), 0) FROM upload_intents WHERE user_id = ?), NULL, ?)"
    } else {
        "INSERT OR IGNORE INTO user_capacities
         (user_id, capacity_bytes, used_bytes, expires_at, updated_at)
         VALUES (?, ?, (SELECT COALESCE(SUM(size), 0) FROM photos WHERE user_id = ?)
           + (SELECT COALESCE(SUM(size), 0) FROM photo_trash WHERE user_id = ?)
           + (SELECT COALESCE(SUM(size), 0) FROM upload_intents WHERE user_id = ?), NULL, ?)"
    };
    sqlx::query(capacity_sql)
        .bind(&id)
        .bind(GUEST_CAPACITY_BYTES)
        .bind(&id)
        .bind(&id)
        .bind(&id)
        .bind(now())
        .execute(&state.pool)
        .await?;
    Ok(id)
}

fn default_capacity_for_user(user_id: &str) -> i64 {
    if user_id == "system-guest" {
        GUEST_CAPACITY_BYTES
    } else {
        DEFAULT_USER_CAPACITY_BYTES
    }
}

async fn public_upload(
    State(state): State<AppState>,
    OptionalAuthUser(user): OptionalAuthUser,
    multipart: Multipart,
) -> Result<Json<Value>, AppError> {
    let user_id = match user {
        Some(user) => user.id,
        None => ensure_guest_user(&state).await?,
    };
    let photo = upload_photo_for_user(&state, &user_id, multipart).await?;
    Ok(Json(json!({
        "status": true,
        "message": "上传成功",
        "data": legacy_photo(photo, &state.config.public_base_url)
    })))
}

async fn public_settings(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let rows = sqlx::query_as::<_, (String, String)>("SELECT `key`, value FROM settings")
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

async fn install_status(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let installed = user_count(&state.pool).await? > 0;
    Ok(Json(json!({
        "installed": installed,
        "brand": state.config.brand,
        "version": state.config.version,
        "license_mode": state.config.license_mode
    })))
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
    let setting_sql = if is_mysql(&state) {
        "INSERT INTO settings (`key`, value, updated_at) VALUES ('site_name', ?, ?)
         ON DUPLICATE KEY UPDATE value = VALUES(value), updated_at = VALUES(updated_at)"
    } else {
        "INSERT INTO settings (`key`, value, updated_at) VALUES ('site_name', ?, ?)
         ON CONFLICT(`key`) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at"
    };
    sqlx::query(setting_sql)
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

async fn send_code(
    State(state): State<AppState>,
    Json(request): Json<VerificationCodeRequest>,
) -> Result<Json<Value>, AppError> {
    let email = request.email.trim().to_lowercase();
    if !email.contains('@') {
        return Err(AppError::bad_request("email is invalid"));
    }
    let purpose = request
        .purpose
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "reset".to_string());
    let code = rand::thread_rng().gen_range(100_000..=999_999).to_string();
    let expires_at =
        (Utc::now() + Duration::minutes(10)).to_rfc3339_opts(SecondsFormat::Secs, true);
    sqlx::query(
        "INSERT INTO verification_codes
         (id, email, purpose, code, expires_at, used_at, created_at)
         VALUES (?, ?, ?, ?, ?, NULL, ?)",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(&email)
    .bind(&purpose)
    .bind(&code)
    .bind(&expires_at)
    .bind(now())
    .execute(&state.pool)
    .await?;
    let mail_driver = sqlx::query_as::<_, MailDriver>(
        "SELECT id, name, driver, config, enabled, created_at
         FROM mail_drivers WHERE enabled = 1 ORDER BY created_at DESC LIMIT 1",
    )
    .fetch_optional(&state.pool)
    .await?;
    if let Some(driver) = mail_driver {
        if driver.driver == "http" {
            send_verification_mail(&driver, &email, &purpose, &code).await?;
        }
    }
    Ok(Json(json!({
        "sent": true,
        "email": email,
        "purpose": purpose,
        "code": code,
        "expires_at": expires_at
    })))
}

async fn send_verification_mail(
    driver: &MailDriver,
    email: &str,
    purpose: &str,
    code: &str,
) -> Result<(), AppError> {
    let config: Value = serde_json::from_str(&driver.config)
        .map_err(|error| AppError::bad_request(format!("invalid mail config: {error}")))?;
    let endpoint = config
        .get("endpoint")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("mail endpoint is required"))?;
    let response = reqwest::Client::new()
        .post(endpoint)
        .json(&json!({
            "to": email,
            "subject": "OneimgPro verification code",
            "text": format!("Your OneimgPro {} code is {}", purpose, code)
        }))
        .send()
        .await
        .map_err(|error| AppError::internal(error.to_string()))?;
    if !response.status().is_success() {
        return Err(AppError::internal(format!(
            "mail provider returned {}",
            response.status()
        )));
    }
    Ok(())
}

async fn send_sms_code(
    State(state): State<AppState>,
    Json(request): Json<SmsCodeRequest>,
) -> Result<Json<Value>, AppError> {
    let phone = request.phone.trim().to_string();
    if phone.len() < 6 {
        return Err(AppError::bad_request("phone is invalid"));
    }
    let code = rand::thread_rng().gen_range(100_000..=999_999).to_string();
    let expires_at =
        (Utc::now() + Duration::minutes(10)).to_rfc3339_opts(SecondsFormat::Secs, true);
    sqlx::query(
        "INSERT INTO verification_codes
         (id, email, purpose, code, expires_at, used_at, created_at)
         VALUES (?, ?, 'sms', ?, ?, NULL, ?)",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(&phone)
    .bind(&code)
    .bind(&expires_at)
    .bind(now())
    .execute(&state.pool)
    .await?;
    let driver = sqlx::query_as::<_, SmsDriver>(
        "SELECT id, name, driver, config, enabled, created_at
         FROM sms_drivers WHERE enabled = 1 ORDER BY created_at DESC LIMIT 1",
    )
    .fetch_optional(&state.pool)
    .await?;
    if let Some(driver) = driver {
        if driver.driver == "http" {
            send_sms(&driver, &phone, &code).await?;
        }
    }
    Ok(Json(json!({
        "sent": true,
        "phone": phone,
        "code": code,
        "expires_at": expires_at
    })))
}

async fn send_sms(driver: &SmsDriver, phone: &str, code: &str) -> Result<(), AppError> {
    let config: Value = serde_json::from_str(&driver.config)
        .map_err(|error| AppError::bad_request(format!("invalid SMS config: {error}")))?;
    let endpoint = config
        .get("endpoint")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("SMS endpoint is required"))?;
    let response = reqwest::Client::new()
        .post(endpoint)
        .json(&json!({
            "to": phone,
            "text": format!("Your OneimgPro verification code is {}", code)
        }))
        .send()
        .await
        .map_err(|error| AppError::internal(error.to_string()))?;
    if !response.status().is_success() {
        return Err(AppError::internal(format!(
            "SMS provider returned {}",
            response.status()
        )));
    }
    Ok(())
}

async fn reset_password(
    State(state): State<AppState>,
    Json(request): Json<ResetPasswordRequest>,
) -> Result<Json<Value>, AppError> {
    if request.password.len() < 8 {
        return Err(AppError::bad_request(
            "password must be at least 8 characters",
        ));
    }
    let email = request.email.trim().to_lowercase();
    let record = sqlx::query_as::<_, (String, String)>(
        "SELECT id, expires_at FROM verification_codes
         WHERE email = ? AND purpose = 'reset' AND code = ? AND used_at IS NULL
         ORDER BY created_at DESC LIMIT 1",
    )
    .bind(&email)
    .bind(request.code.trim())
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::bad_request("verification code is invalid"))?;
    if record.1 < now() {
        return Err(AppError::bad_request("verification code expired"));
    }
    let password_hash = hash_password(&request.password)?;
    let result = sqlx::query("UPDATE users SET password_hash = ? WHERE email = ?")
        .bind(password_hash)
        .bind(&email)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("user not found"));
    }
    sqlx::query("UPDATE verification_codes SET used_at = ? WHERE id = ?")
        .bind(now())
        .bind(&record.0)
        .execute(&state.pool)
        .await?;
    Ok(Json(json!({ "ok": true })))
}

async fn oauth_callback() -> Json<Value> {
    Json(json!({ "ok": true }))
}

async fn oauth_redirect(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let provider = sqlx::query_as::<_, OAuthProvider>(
        "SELECT id, name, driver, config, enabled, created_at
         FROM oauth_providers WHERE id = ? AND enabled = 1",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("OAuth provider not found"))?;
    let config: Value = serde_json::from_str(&provider.config)
        .map_err(|error| AppError::bad_request(format!("invalid OAuth config: {error}")))?;
    let authorize_url = config
        .get("authorize_url")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("OAuth authorize_url is required"))?;
    Ok(Json(
        json!({ "url": authorize_url, "provider_id": provider.id }),
    ))
}

async fn oauth_login(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<OAuthBindRequest>,
) -> Result<Json<AuthResponse>, AppError> {
    let provider = sqlx::query_as::<_, OAuthProvider>(
        "SELECT id, name, driver, config, enabled, created_at
         FROM oauth_providers WHERE id = ? AND enabled = 1",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("OAuth provider not found"))?;
    let existing = sqlx::query_as::<_, OAuthBind>(
        "SELECT id, user_id, provider_id, openid, name, email, created_at
         FROM oauth_binds WHERE provider_id = ? AND openid = ?",
    )
    .bind(&provider.id)
    .bind(&request.openid)
    .fetch_optional(&state.pool)
    .await?;
    let user_id = if let Some(bind) = existing {
        bind.user_id
    } else {
        let email = request
            .email
            .filter(|value| value.contains('@'))
            .unwrap_or_else(|| format!("oauth-{}@oneimg.local", request.openid));
        let name = request
            .name
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| provider.name.clone());
        let user_id = Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO users (id, email, name, password_hash, role, created_at)
             VALUES (?, ?, ?, ?, 'user', ?)",
        )
        .bind(&user_id)
        .bind(&email)
        .bind(&name)
        .bind(hash_password(&Uuid::new_v4().to_string())?)
        .bind(now())
        .execute(&state.pool)
        .await?;
        sqlx::query(
            "INSERT INTO oauth_binds
             (id, user_id, provider_id, openid, name, email, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(&user_id)
        .bind(&provider.id)
        .bind(&request.openid)
        .bind(&name)
        .bind(&email)
        .bind(now())
        .execute(&state.pool)
        .await?;
        user_id
    };
    let token = issue_token(&state.pool, &user_id).await?;
    let user = fetch_user(&state.pool, &user_id).await?;
    Ok(Json(AuthResponse { token, user }))
}

async fn list_oauth_binds(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    let binds = sqlx::query_as::<_, OAuthBind>(
        "SELECT id, user_id, provider_id, openid, name, email, created_at
         FROM oauth_binds WHERE user_id = ? ORDER BY created_at DESC",
    )
    .bind(&user.id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": binds })))
}

async fn bind_oauth(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<OAuthBindRequest>,
) -> Result<Json<OAuthBind>, AppError> {
    let provider = sqlx::query_as::<_, OAuthProvider>(
        "SELECT id, name, driver, config, enabled, created_at
         FROM oauth_providers WHERE id = ? AND enabled = 1",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("OAuth provider not found"))?;
    let bind = OAuthBind {
        id: Uuid::new_v4().to_string(),
        user_id: user.id,
        provider_id: provider.id,
        openid: request.openid,
        name: request.name,
        email: request.email,
        created_at: now(),
    };
    let bind_sql = if is_mysql(&state) {
        "INSERT INTO oauth_binds
         (id, user_id, provider_id, openid, name, email, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)
         ON DUPLICATE KEY UPDATE
           user_id = VALUES(user_id),
           name = VALUES(name),
           email = VALUES(email)"
    } else {
        "INSERT INTO oauth_binds
         (id, user_id, provider_id, openid, name, email, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(provider_id, openid) DO UPDATE SET
           user_id = excluded.user_id,
           name = excluded.name,
           email = excluded.email"
    };
    sqlx::query(bind_sql)
        .bind(&bind.id)
        .bind(&bind.user_id)
        .bind(&bind.provider_id)
        .bind(&bind.openid)
        .bind(&bind.name)
        .bind(&bind.email)
        .bind(&bind.created_at)
        .execute(&state.pool)
        .await?;
    Ok(Json(bind))
}

async fn unbind_oauth(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let result = sqlx::query("DELETE FROM oauth_binds WHERE provider_id = ? AND user_id = ?")
        .bind(&id)
        .bind(&user.id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("OAuth bind not found"));
    }
    Ok(Json(json!({ "unbound": true, "provider_id": id })))
}

async fn me(State(state): State<AppState>, user: AuthUser) -> Result<Json<User>, AppError> {
    Ok(Json(fetch_user(&state.pool, &user.id).await?))
}

async fn update_me(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<ProfileRequest>,
) -> Result<Json<User>, AppError> {
    let current = fetch_user(&state.pool, &user.id).await?;
    let name = request
        .name
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(current.name);
    let email = request
        .email
        .map(|value| value.trim().to_lowercase())
        .filter(|value| !value.is_empty())
        .unwrap_or(current.email);
    if !email.contains('@') {
        return Err(AppError::bad_request("email is invalid"));
    }
    let duplicate =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM users WHERE email = ? AND id <> ?")
            .bind(&email)
            .bind(&user.id)
            .fetch_one(&state.pool)
            .await?;
    if duplicate > 0 {
        return Err(AppError::bad_request("email already exists"));
    }
    sqlx::query("UPDATE users SET name = ?, email = ? WHERE id = ?")
        .bind(&name)
        .bind(&email)
        .bind(&user.id)
        .execute(&state.pool)
        .await?;
    Ok(Json(fetch_user(&state.pool, &user.id).await?))
}

async fn get_user_setting(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<UserSettings>, AppError> {
    let settings = sqlx::query_as::<_, UserSettings>(
        "SELECT user_id, background, language, theme, updated_at
         FROM user_settings WHERE user_id = ?",
    )
    .bind(&user.id)
    .fetch_optional(&state.pool)
    .await?
    .unwrap_or(UserSettings {
        user_id: user.id,
        background: None,
        language: None,
        theme: None,
        updated_at: now(),
    });
    Ok(Json(settings))
}

async fn update_user_setting(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<UserSettingRequest>,
) -> Result<Json<UserSettings>, AppError> {
    let setting_sql = if is_mysql(&state) {
        "INSERT INTO user_settings (user_id, background, language, theme, updated_at)
         VALUES (?, ?, ?, ?, ?)
         ON DUPLICATE KEY UPDATE
           background = VALUES(background),
           language = VALUES(language),
           theme = VALUES(theme),
           updated_at = VALUES(updated_at)"
    } else {
        "INSERT INTO user_settings (user_id, background, language, theme, updated_at)
         VALUES (?, ?, ?, ?, ?)
         ON CONFLICT(user_id) DO UPDATE SET
           background = excluded.background,
           language = excluded.language,
           theme = excluded.theme,
           updated_at = excluded.updated_at"
    };
    sqlx::query(setting_sql)
        .bind(&user.id)
        .bind(&request.background)
        .bind(&request.language)
        .bind(&request.theme)
        .bind(now())
        .execute(&state.pool)
        .await?;
    let settings = sqlx::query_as::<_, UserSettings>(
        "SELECT user_id, background, language, theme, updated_at
         FROM user_settings WHERE user_id = ?",
    )
    .bind(&user.id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(settings))
}

async fn set_user_background(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<UserSettingRequest>,
) -> Result<Json<UserSettings>, AppError> {
    let background = request
        .background
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("background is required"))?;
    let setting_sql = if is_mysql(&state) {
        "INSERT INTO user_settings (user_id, background, language, theme, updated_at)
         VALUES (?, ?, NULL, NULL, ?)
         ON DUPLICATE KEY UPDATE
           background = VALUES(background),
           updated_at = VALUES(updated_at)"
    } else {
        "INSERT INTO user_settings (user_id, background, language, theme, updated_at)
         VALUES (?, ?, NULL, NULL, ?)
         ON CONFLICT(user_id) DO UPDATE SET
           background = excluded.background,
           updated_at = excluded.updated_at"
    };
    sqlx::query(setting_sql)
        .bind(&user.id)
        .bind(background)
        .bind(now())
        .execute(&state.pool)
        .await?;
    get_user_setting(State(state), user).await
}

async fn clear_user_background(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<UserSettings>, AppError> {
    let setting_sql = if is_mysql(&state) {
        "INSERT INTO user_settings (user_id, background, language, theme, updated_at)
         VALUES (?, NULL, NULL, NULL, ?)
         ON DUPLICATE KEY UPDATE
           background = NULL,
           updated_at = VALUES(updated_at)"
    } else {
        "INSERT INTO user_settings (user_id, background, language, theme, updated_at)
         VALUES (?, NULL, NULL, NULL, ?)
         ON CONFLICT(user_id) DO UPDATE SET
           background = NULL,
           updated_at = excluded.updated_at"
    };
    sqlx::query(setting_sql)
        .bind(&user.id)
        .bind(now())
        .execute(&state.pool)
        .await?;
    get_user_setting(State(state), user).await
}

async fn bind_phone(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<PhoneRequest>,
) -> Result<Json<Value>, AppError> {
    let phone = request.phone.trim();
    if phone.len() < 6 {
        return Err(AppError::bad_request("phone is invalid"));
    }
    sqlx::query("UPDATE users SET phone = ? WHERE id = ?")
        .bind(phone)
        .bind(&user.id)
        .execute(&state.pool)
        .await?;
    Ok(Json(json!({ "ok": true, "phone": phone })))
}

async fn bind_email(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<EmailRequest>,
) -> Result<Json<User>, AppError> {
    let email = request.email.trim().to_lowercase();
    if !email.contains('@') {
        return Err(AppError::bad_request("email is invalid"));
    }
    let duplicate =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM users WHERE email = ? AND id <> ?")
            .bind(&email)
            .bind(&user.id)
            .fetch_one(&state.pool)
            .await?;
    if duplicate > 0 {
        return Err(AppError::bad_request("email already exists"));
    }
    sqlx::query("UPDATE users SET email = ? WHERE id = ?")
        .bind(&email)
        .bind(&user.id)
        .execute(&state.pool)
        .await?;
    Ok(Json(fetch_user(&state.pool, &user.id).await?))
}

async fn change_password(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<PasswordRequest>,
) -> Result<Json<Value>, AppError> {
    if request.new_password.len() < 8 {
        return Err(AppError::bad_request(
            "new password must be at least 8 characters",
        ));
    }
    let password_hash =
        sqlx::query_scalar::<_, String>("SELECT password_hash FROM users WHERE id = ?")
            .bind(&user.id)
            .fetch_one(&state.pool)
            .await?;
    if !verify_password(&request.current_password, &password_hash) {
        return Err(AppError::bad_request("current password is incorrect"));
    }
    let new_hash = hash_password(&request.new_password)?;
    sqlx::query("UPDATE users SET password_hash = ? WHERE id = ?")
        .bind(new_hash)
        .bind(&user.id)
        .execute(&state.pool)
        .await?;
    Ok(Json(json!({ "ok": true })))
}

async fn list_tokens(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    let tokens = sqlx::query_as::<_, TokenInfo>(
        "SELECT token_hash AS id, expires_at, created_at
         FROM tokens WHERE user_id = ? ORDER BY created_at DESC",
    )
    .bind(&user.id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": tokens })))
}

async fn get_token(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<TokenInfo>, AppError> {
    let token = sqlx::query_as::<_, TokenInfo>(
        "SELECT token_hash AS id, expires_at, created_at
         FROM tokens WHERE token_hash = ? AND user_id = ?",
    )
    .bind(&id)
    .bind(&user.id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("token not found"))?;
    Ok(Json(token))
}

async fn create_user_token(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    let token = issue_token(&state.pool, &user.id).await?;
    Ok(Json(json!({ "token": token })))
}

async fn revoke_token(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let result = sqlx::query("DELETE FROM tokens WHERE token_hash = ? AND user_id = ?")
        .bind(&id)
        .bind(&user.id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("token not found"));
    }
    Ok(Json(json!({ "revoked": true, "id": id })))
}

async fn list_photos(
    State(state): State<AppState>,
    user: AuthUser,
    Query(query): Query<PhotoQuery>,
) -> Result<Json<Value>, AppError> {
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(20).clamp(1, 100);
    let offset = (page - 1) * per_page;
    let mut builder = QueryBuilder::<sqlx::Any>::new(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE 1 = 1",
    );
    if !user.is_admin() {
        builder.push(" AND user_id = ");
        builder.push_bind(&user.id);
    }
    if let Some(album_id) = query.album_id {
        builder.push(" AND album_id = ");
        builder.push_bind(album_id);
    }
    if let Some(tag_id) = query.tag_id {
        builder.push(
            " AND EXISTS (SELECT 1 FROM taggables tg WHERE tg.photo_id = photos.id AND tg.tag_id = ",
        );
        builder.push_bind(tag_id);
        builder.push(")");
    }
    if let Some(search) = query.search.filter(|value| !value.trim().is_empty()) {
        builder.push(" AND filename LIKE ");
        builder.push_bind(format!("%{}%", search.trim()));
    }
    builder.push(" ORDER BY created_at DESC LIMIT ");
    builder.push_bind(per_page);
    builder.push(" OFFSET ");
    builder.push_bind(offset);
    let photos = builder
        .build_query_as::<Photo>()
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(json!({
        "data": photos,
        "meta": { "page": page, "per_page": per_page }
    })))
}

async fn get_photo(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Photo>, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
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

async fn photo_file(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Response, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    if photo.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let bytes = state.storage.read(&photo.path).await?;
    Ok(([(header::CONTENT_TYPE, photo.mime)], Bytes::from(bytes)).into_response())
}

async fn user_photo_thumbnail(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Response, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    if photo.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let (path, mime) = match &photo.thumbnail_path {
        Some(path) => (path.as_str(), "image/png".to_string()),
        None => (photo.path.as_str(), photo.mime),
    };
    let bytes = state.storage.read(path).await?;
    Ok(([(header::CONTENT_TYPE, mime)], Bytes::from(bytes)).into_response())
}

async fn user_photo_download(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Response, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    if photo.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let bytes = state.storage.read(&photo.path).await?;
    Ok((
        [
            (header::CONTENT_TYPE, photo.mime),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{}\"", photo.filename),
            ),
        ],
        Bytes::from(bytes),
    )
        .into_response())
}

async fn photo_ai_tasks(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(photo_id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&photo_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    if photo.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let tasks = sqlx::query_as::<_, AiTask>(
        "SELECT id, user_id, photo_id, kind, status, result, created_at, updated_at
         FROM ai_tasks WHERE photo_id = ? ORDER BY created_at DESC",
    )
    .bind(&photo_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": tasks })))
}

async fn photo_scan_tasks(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(photo_id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&photo_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    if photo.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let tasks = sqlx::query_as::<_, ScanTask>(
        "SELECT id, user_id, photo_id, status, result, created_at, updated_at
         FROM scan_tasks WHERE photo_id = ? ORDER BY created_at DESC",
    )
    .bind(&photo_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": tasks })))
}

async fn photo_shares(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(photo_id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&photo_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    if photo.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let shares = sqlx::query_as::<_, Share>(
        "SELECT id, photo_id, token, expires_at, created_at
         FROM shares WHERE photo_id = ? ORDER BY created_at DESC",
    )
    .bind(&photo_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": shares })))
}

async fn user_photo_likes(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(photo_id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&photo_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    if photo.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let count = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM likes WHERE photo_id = ?")
        .bind(&photo_id)
        .fetch_one(&state.pool)
        .await?;
    Ok(Json(json!({ "photo_id": photo_id, "count": count })))
}

async fn update_photo(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<PhotoUpdateRequest>,
) -> Result<Json<Photo>, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    if photo.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    if let Some(album_id) = &request.album_id {
        let album = sqlx::query_as::<_, Album>(
            "SELECT id, user_id, name, created_at FROM albums WHERE id = ?",
        )
        .bind(album_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::not_found("album not found"))?;
        if album.user_id != user.id && !user.is_admin() {
            return Err(AppError::Forbidden);
        }
    }
    let filename = request.filename.unwrap_or(photo.filename);
    let album_id = request.album_id.or(photo.album_id);
    sqlx::query("UPDATE photos SET filename = ?, album_id = ? WHERE id = ?")
        .bind(&filename)
        .bind(&album_id)
        .bind(&id)
        .execute(&state.pool)
        .await?;
    let updated = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(updated))
}

fn image_details(format: image::ImageFormat) -> Result<(&'static str, &'static str), AppError> {
    match format {
        image::ImageFormat::Png => Ok(("png", "image/png")),
        image::ImageFormat::Jpeg => Ok(("jpg", "image/jpeg")),
        image::ImageFormat::Gif => Ok(("gif", "image/gif")),
        image::ImageFormat::WebP => Ok(("webp", "image/webp")),
        _ => Err(AppError::bad_request("file is not a supported image")),
    }
}

fn decode_upload(
    bytes: &[u8],
) -> Result<(image::DynamicImage, &'static str, &'static str), AppError> {
    let format = image::guess_format(bytes)
        .map_err(|_| AppError::bad_request("file is not a supported image"))?;
    let (extension, mime) = image_details(format)?;
    let image = image::load_from_memory_with_format(bytes, format)
        .map_err(|_| AppError::bad_request("file is not a supported image"))?;
    Ok((image, extension, mime))
}

fn thumbnail_png(image: &image::DynamicImage) -> Result<Vec<u8>, AppError> {
    let mut cursor = Cursor::new(Vec::new());
    image
        .thumbnail(512, 512)
        .write_to(&mut cursor, image::ImageFormat::Png)
        .map_err(|error| AppError::internal(error.to_string()))?;
    Ok(cursor.into_inner())
}

async fn persist_photo(
    state: &AppState,
    photo: Photo,
    original: Vec<u8>,
    thumbnail: Vec<u8>,
) -> Result<Photo, AppError> {
    let original_path = photo.path.clone();
    let thumbnail_path = photo.thumbnail_path.clone();
    begin_upload(state, &photo).await?;

    let result: Result<(), AppError> = async {
        state.storage.write(&original_path, original).await?;
        if let Some(path) = &thumbnail_path {
            state.storage.write(path, thumbnail).await?;
        }
        let mut transaction = crate::db::begin_write(&state.pool).await?;
        let claimed = sqlx::query("DELETE FROM upload_intents WHERE photo_id = ?")
            .bind(&photo.id)
            .execute(&mut *transaction)
            .await?;
        if claimed.rows_affected() != 1 {
            return Err(AppError::internal("upload reservation was lost"));
        }
        sqlx::query(
            "INSERT INTO photos
             (id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&photo.id)
        .bind(&photo.user_id)
        .bind(&photo.album_id)
        .bind(&photo.filename)
        .bind(&photo.path)
        .bind(&photo.thumbnail_path)
        .bind(&photo.mime)
        .bind(photo.size)
        .bind(photo.width)
        .bind(photo.height)
        .bind(&photo.created_at)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }
    .await;
    if let Err(error) = result {
        let cleanup = cleanup_upload_intent(state, &photo.id).await;
        if matches!(&cleanup, Ok(false)) {
            if let Err(cleanup_error) = track_upload_files(state, &photo).await {
                tracing::error!(%cleanup_error, photo_id = %photo.id, "failed to queue upload compensation");
            }
        }
        if let Err(cleanup_error) = cleanup {
            tracing::error!(%cleanup_error, photo_id = %photo.id, "failed to compensate upload intent");
        }
        return Err(error);
    }
    Ok(photo)
}

async fn begin_upload(state: &AppState, photo: &Photo) -> Result<(), AppError> {
    let mysql = is_mysql(state);
    let timestamp = now();
    let expires_at =
        (Utc::now() + Duration::minutes(15)).to_rfc3339_opts(SecondsFormat::Secs, true);
    let mut transaction = crate::db::begin_write(&state.pool).await?;
    reserve_capacity_in_transaction(
        &mut transaction,
        mysql,
        &photo.user_id,
        photo.size,
        &timestamp,
    )
    .await?;
    sqlx::query(
        "INSERT INTO upload_intents
         (photo_id, user_id, original_path, thumbnail_path, size, expires_at, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&photo.id)
    .bind(&photo.user_id)
    .bind(&photo.path)
    .bind(&photo.thumbnail_path)
    .bind(photo.size)
    .bind(&expires_at)
    .bind(&timestamp)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(())
}

async fn track_upload_files(state: &AppState, photo: &Photo) -> Result<(), AppError> {
    let mysql = is_mysql(state);
    let mut transaction = crate::db::begin_write(&state.pool).await?;
    let job_id = format!("upload-intent:{}", photo.id);
    crate::worker::track_object_cleanup(&mut transaction, mysql, &job_id, 0, None, &photo.path)
        .await?;
    if let Some(path) = photo
        .thumbnail_path
        .as_deref()
        .filter(|path| *path != photo.path)
    {
        crate::worker::track_object_cleanup(&mut transaction, mysql, &job_id, 0, None, path)
            .await?;
    }
    transaction.commit().await?;
    Ok(())
}

async fn cleanup_upload_intent(state: &AppState, photo_id: &str) -> Result<bool, AppError> {
    let mysql = is_mysql(state);
    let select_sql = if mysql {
        "SELECT user_id, original_path, thumbnail_path, size
         FROM upload_intents WHERE photo_id = ? FOR UPDATE"
    } else {
        "SELECT user_id, original_path, thumbnail_path, size
         FROM upload_intents WHERE photo_id = ?"
    };
    let mut transaction = crate::db::begin_write(&state.pool).await?;
    let intent = sqlx::query_as::<_, (String, String, Option<String>, i64)>(select_sql)
        .bind(photo_id)
        .fetch_optional(&mut *transaction)
        .await?;
    let Some((user_id, original_path, thumbnail_path, size)) = intent else {
        transaction.rollback().await?;
        return Ok(false);
    };
    sqlx::query("DELETE FROM upload_intents WHERE photo_id = ?")
        .bind(photo_id)
        .execute(&mut *transaction)
        .await?;
    release_capacity_in_transaction(&mut transaction, mysql, &user_id, size, &now()).await?;
    crate::worker::track_object_cleanup(
        &mut transaction,
        mysql,
        &format!("upload-intent:{photo_id}"),
        0,
        None,
        &original_path,
    )
    .await?;
    if let Some(path) = thumbnail_path
        .as_deref()
        .filter(|path| *path != original_path)
    {
        crate::worker::track_object_cleanup(
            &mut transaction,
            mysql,
            &format!("upload-intent:{photo_id}"),
            0,
            None,
            path,
        )
        .await?;
    }
    transaction.commit().await?;
    Ok(true)
}

async fn process_photo(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<ProcessRequest>,
) -> Result<Json<Photo>, AppError> {
    let source = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    if source.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let bytes = state.storage.read(&source.path).await?;
    let image = image::load_from_memory(&bytes)
        .map_err(|error| AppError::bad_request(format!("invalid image: {error}")))?;
    let image = if request.width.is_some() || request.height.is_some() {
        image.resize(
            request.width.unwrap_or(image.width()),
            request.height.unwrap_or(image.height()),
            image::imageops::FilterType::Lanczos3,
        )
    } else {
        image
    };
    let format = request
        .format
        .unwrap_or_else(|| "png".to_string())
        .to_lowercase();
    let (extension, mime, image_format) = match format.as_str() {
        "jpg" | "jpeg" => ("jpg", "image/jpeg", image::ImageFormat::Jpeg),
        "webp" => ("webp", "image/webp", image::ImageFormat::WebP),
        _ => ("png", "image/png", image::ImageFormat::Png),
    };
    let mut cursor = Cursor::new(Vec::new());
    image
        .write_to(&mut cursor, image_format)
        .map_err(|error| AppError::internal(error.to_string()))?;
    let processed = cursor.into_inner();
    let new_id = Uuid::new_v4().to_string();
    let relative_path = format!("{}/{}.{}", user.id, new_id, extension);
    let processed_size = processed.len() as i64;
    let thumbnail_relative = format!("{}/{}-thumb.png", user.id, new_id);
    let thumbnail = thumbnail_png(&image)?;
    let photo = Photo {
        id: new_id,
        user_id: user.id.clone(),
        album_id: source.album_id,
        filename: format!("processed-{}.{}", source.id, extension),
        path: relative_path,
        thumbnail_path: Some(thumbnail_relative),
        mime: mime.to_string(),
        size: processed_size,
        width: Some(image.width() as i64),
        height: Some(image.height() as i64),
        created_at: now(),
    };
    let photo = persist_photo(&state, photo, processed, thumbnail).await?;
    Ok(Json(photo))
}

async fn schedule_auto_delete(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(photo_id): AxumPath<String>,
    Json(request): Json<AutoDeleteRequest>,
) -> Result<Json<Value>, AppError> {
    if request.after_seconds <= 0 {
        return Err(AppError::bad_request("after_seconds must be positive"));
    }
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&photo_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    if photo.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let delete_at = (Utc::now() + Duration::seconds(request.after_seconds))
        .to_rfc3339_opts(SecondsFormat::Secs, true);
    let job_id = create_job(
        &state,
        &user.id,
        "auto_delete_photo",
        &json!({ "photo_id": photo.id, "delete_at": delete_at }),
    )
    .await?;
    Ok(Json(json!({
        "job_id": job_id,
        "photo_id": photo.id,
        "delete_at": delete_at
    })))
}

async fn upload_photo(
    State(state): State<AppState>,
    user: AuthUser,
    multipart: Multipart,
) -> Result<Json<Photo>, AppError> {
    Ok(Json(
        upload_photo_for_user(&state, &user.id, multipart).await?,
    ))
}

async fn upload_photo_for_user(
    state: &AppState,
    user_id: &str,
    mut multipart: Multipart,
) -> Result<Photo, AppError> {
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
        let bytes = field
            .bytes()
            .await
            .map_err(|error| AppError::bad_request(error.to_string()))?;
        if bytes.len() > MAX_UPLOAD_BYTES {
            return Err(AppError::bad_request("file is larger than 64 MB"));
        }
        let (image, extension, mime) = decode_upload(&bytes)?;
        let thumbnail = thumbnail_png(&image)?;
        let id = Uuid::new_v4().to_string();
        let relative_path = format!("{}/{}.{}", user_id, id, extension);
        let thumbnail_relative = format!("{}/{}-thumb.png", user_id, id);
        let photo = Photo {
            id,
            user_id: user_id.to_string(),
            album_id: None,
            filename,
            path: relative_path,
            thumbnail_path: Some(thumbnail_relative),
            mime: mime.to_string(),
            size: bytes.len() as i64,
            width: Some(image.width() as i64),
            height: Some(image.height() as i64),
            created_at: now(),
        };
        let photo = persist_photo(state, photo, bytes.to_vec(), thumbnail).await?;
        uploaded = Some(photo);
        break;
    }
    uploaded.ok_or_else(|| AppError::bad_request("multipart field 'file' is required"))
}

fn request_photo_ids(request: &Value) -> Result<Vec<String>, AppError> {
    let values = request
        .get("ids")
        .or_else(|| request.get("photo_ids"))
        .and_then(Value::as_array);
    if let Some(values) = values {
        let ids = values
            .iter()
            .filter_map(Value::as_str)
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        if !ids.is_empty() {
            return Ok(ids);
        }
    }
    request
        .get("id")
        .and_then(Value::as_str)
        .map(|id| vec![id.to_string()])
        .ok_or_else(|| AppError::bad_request("photo ids are required"))
}

async fn legacy_update_photos(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let ids = request_photo_ids(&request)?;
    let filename = request
        .get("filename")
        .or_else(|| request.get("name"))
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let album_id = request
        .get("album_id")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    for id in &ids {
        let _ = update_photo(
            State(state.clone()),
            user.clone(),
            AxumPath(id.clone()),
            Json(PhotoUpdateRequest {
                filename: filename.clone(),
                album_id: album_id.clone(),
            }),
        )
        .await?;
    }
    Ok(Json(json!({ "updated": ids.len(), "ids": ids })))
}

async fn legacy_rehandle_photos(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let ids = request_photo_ids(&request)?;
    if ids.len() > 100 {
        return Err(AppError::bad_request("at most 100 photos can be rehandled"));
    }
    let mut dispatched_ids = Vec::new();
    let mut skipped = 0_usize;
    for id in ids {
        let exists = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM photos WHERE id = ? AND user_id = ?",
        )
        .bind(&id)
        .bind(&user.id)
        .fetch_one(&state.pool)
        .await?;
        if exists == 0 {
            skipped += 1;
            continue;
        }
        create_job(
            &state,
            &user.id,
            "rehandle_photo",
            &json!({ "photo_id": id }),
        )
        .await?;
        dispatched_ids.push(id);
    }
    Ok(Json(json!({
        "dispatched": dispatched_ids.len(),
        "dispatched_ids": dispatched_ids,
        "skipped": skipped
    })))
}

async fn legacy_rehandle_status(
    State(state): State<AppState>,
    user: AuthUser,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let raw = query
        .get("ids")
        .ok_or_else(|| AppError::bad_request("photo ids are required"))?;
    let ids: Vec<String> = raw
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split(',')
        .map(|value| value.trim().trim_matches('"').to_string())
        .filter(|value| !value.is_empty())
        .collect();
    if ids.is_empty() {
        return Err(AppError::bad_request("photo ids are required"));
    }
    let jobs = sqlx::query_as::<_, Job>(
        "SELECT id, user_id, kind, status, payload, created_at, updated_at
         FROM jobs WHERE user_id = ? AND kind = 'rehandle_photo' ORDER BY created_at DESC",
    )
    .bind(&user.id)
    .fetch_all(&state.pool)
    .await?;
    let mut completed = Vec::new();
    let mut pending = Vec::new();
    for id in ids {
        let is_completed = jobs.iter().any(|job| {
            job.status == "completed"
                && serde_json::from_str::<Value>(&job.payload)
                    .ok()
                    .and_then(|payload| {
                        payload
                            .get("photo_id")
                            .and_then(Value::as_str)
                            .map(ToString::to_string)
                    })
                    .as_deref()
                    == Some(id.as_str())
        });
        if is_completed {
            completed.push(id);
        } else {
            pending.push(id);
        }
    }
    Ok(Json(json!({ "completed": completed, "pending": pending })))
}

async fn create_photo_private_url(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let minutes = request
        .get("minutes")
        .and_then(Value::as_u64)
        .ok_or_else(|| AppError::bad_request("minutes is required"))?;
    if minutes > 43_200 {
        return Err(AppError::bad_request("minutes must not exceed 43200"));
    }
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    if photo.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let token = new_token();
    let expires_at = (minutes > 0).then(|| {
        (Utc::now() + Duration::minutes(minutes as i64)).to_rfc3339_opts(SecondsFormat::Secs, true)
    });
    sqlx::query(
        "INSERT INTO shares (id, photo_id, token, expires_at, created_at)
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(&photo.id)
    .bind(&token)
    .bind(&expires_at)
    .bind(now())
    .execute(&state.pool)
    .await?;
    Ok(Json(json!({
        "private_url": format!(
            "{}/api/v2/shares/{}/file",
            state.config.public_base_url.trim_end_matches('/'),
            token
        ),
        "expired_at": expires_at
    })))
}

async fn legacy_attach_photo_tags(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(photo_id): AxumPath<String>,
    Json(request): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&photo_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    if photo.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let mut names = Vec::new();
    if let Some(tags) = request.get("tags").and_then(Value::as_array) {
        names.extend(
            tags.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string),
        );
    }
    if let Some(tags) = request.get("tag_ids").and_then(Value::as_array) {
        for tag_id in tags.iter().filter_map(Value::as_str) {
            if let Some(name) =
                sqlx::query_scalar::<_, String>("SELECT name FROM tags WHERE id = ?")
                    .bind(tag_id)
                    .fetch_optional(&state.pool)
                    .await?
            {
                names.push(name);
            }
        }
    }
    if names.is_empty() {
        return Err(AppError::bad_request("tag names or tag_ids are required"));
    }
    for name in &names {
        let tag = if let Some(tag) =
            sqlx::query_as::<_, Tag>("SELECT id, name, created_at FROM tags WHERE name = ?")
                .bind(name)
                .fetch_optional(&state.pool)
                .await?
        {
            tag
        } else {
            let tag = Tag {
                id: Uuid::new_v4().to_string(),
                name: name.clone(),
                created_at: now(),
            };
            sqlx::query("INSERT INTO tags (id, name, created_at) VALUES (?, ?, ?)")
                .bind(&tag.id)
                .bind(&tag.name)
                .bind(&tag.created_at)
                .execute(&state.pool)
                .await?;
            tag
        };
        let insert_sql = if is_mysql(&state) {
            "INSERT IGNORE INTO taggables (tag_id, photo_id, created_at) VALUES (?, ?, ?)"
        } else {
            "INSERT OR IGNORE INTO taggables (tag_id, photo_id, created_at) VALUES (?, ?, ?)"
        };
        sqlx::query(insert_sql)
            .bind(&tag.id)
            .bind(&photo_id)
            .bind(now())
            .execute(&state.pool)
            .await?;
    }
    Ok(Json(json!({ "attached": names.len(), "tags": names })))
}

async fn legacy_remove_photo_tags(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(photo_id): AxumPath<String>,
    Json(request): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&photo_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    if photo.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let mut removed = 0_u64;
    if let Some(tags) = request.get("tags").and_then(Value::as_array) {
        for name in tags.iter().filter_map(Value::as_str) {
            removed += sqlx::query(
                "DELETE FROM taggables
                 WHERE photo_id = ? AND tag_id IN (SELECT id FROM tags WHERE name = ?)",
            )
            .bind(&photo_id)
            .bind(name)
            .execute(&state.pool)
            .await?
            .rows_affected();
        }
    }
    if let Some(tags) = request.get("tag_ids").and_then(Value::as_array) {
        for tag_id in tags.iter().filter_map(Value::as_str) {
            removed += sqlx::query("DELETE FROM taggables WHERE photo_id = ? AND tag_id = ?")
                .bind(&photo_id)
                .bind(tag_id)
                .execute(&state.pool)
                .await?
                .rows_affected();
        }
    }
    Ok(Json(json!({ "removed": removed })))
}

async fn delete_photo(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    if photo.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    if !crate::worker::delete_photo_now(&state, &photo.id, &photo.user_id).await? {
        return Err(AppError::not_found("photo not found"));
    }
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn admin_delete_photo(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    if !move_photo_to_trash(&state, photo, &user.id).await? {
        return Err(AppError::not_found("photo not found"));
    }
    Ok(Json(json!({ "deleted": true, "trashed": true, "id": id })))
}

async fn move_photo_to_trash(
    state: &AppState,
    photo: Photo,
    deleted_by: &str,
) -> Result<bool, AppError> {
    let mysql = is_mysql(state);
    retry_transient_database_operation(mysql, || {
        let state = state.clone();
        let photo = photo.clone();
        let deleted_by = deleted_by.to_string();
        async move { move_photo_to_trash_once(&state, &photo, &deleted_by).await }
    })
    .await
}

async fn retry_transient_database_operation<T, F, Fut>(
    mysql: bool,
    mut operation: F,
) -> Result<T, AppError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, AppError>>,
{
    const MAX_RETRIES: u8 = 3;
    let mut retries = 0;
    loop {
        match operation().await {
            Err(error) if mysql && retries < MAX_RETRIES && error.is_transient_database_error() => {
                retries += 1;
                tracing::warn!(%error, retry = retries, "photo trash move hit a transient database lock; retrying");
                tokio::time::sleep(std::time::Duration::from_millis(10 * u64::from(retries))).await;
            }
            result => return result,
        }
    }
}

async fn move_photo_to_trash_once(
    state: &AppState,
    photo: &Photo,
    deleted_by: &str,
) -> Result<bool, AppError> {
    let mysql = is_mysql(state);
    let select_sql = if mysql {
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ? FOR UPDATE"
    } else {
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?"
    };
    let mut transaction = crate::db::begin_write(&state.pool).await?;
    if mysql {
        sqlx::query("SELECT id FROM photo_trash WHERE id = ? FOR UPDATE")
            .bind(&photo.id)
            .fetch_optional(&mut *transaction)
            .await?;
    }
    let current = sqlx::query_as::<_, Photo>(select_sql)
        .bind(&photo.id)
        .fetch_optional(&mut *transaction)
        .await?;
    let Some(photo) = current else {
        transaction.rollback().await?;
        return Ok(false);
    };
    sqlx::query(
        "INSERT INTO photo_trash
         (id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height,
          created_at, deleted_at, deleted_by)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&photo.id)
    .bind(&photo.user_id)
    .bind(&photo.album_id)
    .bind(&photo.filename)
    .bind(&photo.path)
    .bind(&photo.thumbnail_path)
    .bind(&photo.mime)
    .bind(photo.size)
    .bind(photo.width)
    .bind(photo.height)
    .bind(&photo.created_at)
    .bind(now())
    .bind(deleted_by)
    .execute(&mut *transaction)
    .await?;
    sqlx::query(
        "INSERT INTO photo_trash_shares (id, photo_id, token, expires_at, created_at)
         SELECT id, photo_id, token, expires_at, created_at
         FROM shares WHERE photo_id = ?",
    )
    .bind(&photo.id)
    .execute(&mut *transaction)
    .await?;
    sqlx::query("DELETE FROM photos WHERE id = ?")
        .bind(&photo.id)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(true)
}

async fn delete_photos(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<PhotoIdsRequest>,
) -> Result<Json<Value>, AppError> {
    let mut deleted = 0_u64;
    for id in request.photo_ids {
        let photo = sqlx::query_as::<_, Photo>(
            "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
             FROM photos WHERE id = ?",
        )
        .bind(&id)
        .fetch_optional(&state.pool)
        .await?;
        let Some(photo) = photo else {
            continue;
        };
        if photo.user_id != user.id && !user.is_admin() {
            continue;
        }
        if !crate::worker::delete_photo_now(&state, &photo.id, &photo.user_id).await? {
            continue;
        }
        deleted += 1;
    }
    Ok(Json(json!({ "deleted": deleted })))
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

async fn get_album(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Album>, AppError> {
    let album =
        sqlx::query_as::<_, Album>("SELECT id, user_id, name, created_at FROM albums WHERE id = ?")
            .bind(&id)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(|| AppError::not_found("album not found"))?;
    if album.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    Ok(Json(album))
}

async fn update_album(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<AlbumUpdateRequest>,
) -> Result<Json<Album>, AppError> {
    let album =
        sqlx::query_as::<_, Album>("SELECT id, user_id, name, created_at FROM albums WHERE id = ?")
            .bind(&id)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(|| AppError::not_found("album not found"))?;
    if album.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let name = request.name.trim();
    if name.is_empty() {
        return Err(AppError::bad_request("album name is required"));
    }
    sqlx::query("UPDATE albums SET name = ? WHERE id = ?")
        .bind(name)
        .bind(&id)
        .execute(&state.pool)
        .await?;
    let updated =
        sqlx::query_as::<_, Album>("SELECT id, user_id, name, created_at FROM albums WHERE id = ?")
            .bind(&id)
            .fetch_one(&state.pool)
            .await?;
    Ok(Json(updated))
}

async fn set_album_password(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<AlbumPasswordRequest>,
) -> Result<Json<Value>, AppError> {
    let album =
        sqlx::query_as::<_, Album>("SELECT id, user_id, name, created_at FROM albums WHERE id = ?")
            .bind(&id)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(|| AppError::not_found("album not found"))?;
    if album.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    if request.password.is_empty() {
        return Err(AppError::bad_request("password is required"));
    }
    let password_hash = hash_password(&request.password)?;
    let mut transaction = crate::db::begin_write(&state.pool).await?;
    sqlx::query("UPDATE albums SET password_hash = ? WHERE id = ?")
        .bind(password_hash)
        .bind(&id)
        .execute(&mut *transaction)
        .await?;
    sqlx::query("DELETE FROM album_grants WHERE album_id = ?")
        .bind(&id)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(Json(json!({ "ok": true })))
}

async fn clear_album_password(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let album =
        sqlx::query_as::<_, Album>("SELECT id, user_id, name, created_at FROM albums WHERE id = ?")
            .bind(&id)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(|| AppError::not_found("album not found"))?;
    if album.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let mut transaction = crate::db::begin_write(&state.pool).await?;
    sqlx::query("UPDATE albums SET password_hash = NULL WHERE id = ?")
        .bind(&id)
        .execute(&mut *transaction)
        .await?;
    sqlx::query("DELETE FROM album_grants WHERE album_id = ?")
        .bind(&id)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(Json(json!({ "ok": true })))
}

async fn attach_album_tags(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<AlbumTagsRequest>,
) -> Result<Json<Value>, AppError> {
    let album =
        sqlx::query_as::<_, Album>("SELECT id, user_id, name, created_at FROM albums WHERE id = ?")
            .bind(&id)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(|| AppError::not_found("album not found"))?;
    if album.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let mut updated = 0_u64;
    for tag_id in request.tag_ids {
        let insert_sql = if is_mysql(&state) {
            "INSERT IGNORE INTO album_tags (album_id, tag_id, created_at) VALUES (?, ?, ?)"
        } else {
            "INSERT OR IGNORE INTO album_tags (album_id, tag_id, created_at) VALUES (?, ?, ?)"
        };
        let result = sqlx::query(insert_sql)
            .bind(&id)
            .bind(&tag_id)
            .bind(now())
            .execute(&state.pool)
            .await?;
        updated += result.rows_affected();
    }
    Ok(Json(json!({ "updated": updated, "album_id": id })))
}

async fn detach_album_tags(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<AlbumTagsRequest>,
) -> Result<Json<Value>, AppError> {
    let album =
        sqlx::query_as::<_, Album>("SELECT id, user_id, name, created_at FROM albums WHERE id = ?")
            .bind(&id)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(|| AppError::not_found("album not found"))?;
    if album.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let mut updated = 0_u64;
    for tag_id in request.tag_ids {
        let result = sqlx::query("DELETE FROM album_tags WHERE album_id = ? AND tag_id = ?")
            .bind(&id)
            .bind(&tag_id)
            .execute(&state.pool)
            .await?;
        updated += result.rows_affected();
    }
    Ok(Json(json!({ "updated": updated, "album_id": id })))
}

async fn delete_album(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let album =
        sqlx::query_as::<_, Album>("SELECT id, user_id, name, created_at FROM albums WHERE id = ?")
            .bind(&id)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(|| AppError::not_found("album not found"))?;
    if album.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let mut transaction = crate::db::begin_write(&state.pool).await?;
    sqlx::query("DELETE FROM album_grants WHERE album_id = ?")
        .bind(&id)
        .execute(&mut *transaction)
        .await?;
    sqlx::query("DELETE FROM albums WHERE id = ?")
        .bind(&id)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn list_album_photos(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let album =
        sqlx::query_as::<_, Album>("SELECT id, user_id, name, created_at FROM albums WHERE id = ?")
            .bind(&id)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(|| AppError::not_found("album not found"))?;
    if album.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let photos = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE album_id = ? ORDER BY created_at DESC",
    )
    .bind(&id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": photos })))
}

async fn add_album_photos(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<AlbumPhotosRequest>,
) -> Result<Json<Value>, AppError> {
    let album =
        sqlx::query_as::<_, Album>("SELECT id, user_id, name, created_at FROM albums WHERE id = ?")
            .bind(&id)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(|| AppError::not_found("album not found"))?;
    if album.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let mut updated = 0_u64;
    for photo_id in request.photo_ids {
        let result = if user.is_admin() {
            sqlx::query("UPDATE photos SET album_id = ? WHERE id = ?")
                .bind(&id)
                .bind(&photo_id)
                .execute(&state.pool)
                .await?
        } else {
            sqlx::query("UPDATE photos SET album_id = ? WHERE id = ? AND user_id = ?")
                .bind(&id)
                .bind(&photo_id)
                .bind(&user.id)
                .execute(&state.pool)
                .await?
        };
        updated += result.rows_affected();
    }
    Ok(Json(json!({ "updated": updated, "album_id": id })))
}

async fn remove_album_photos(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<AlbumPhotosRequest>,
) -> Result<Json<Value>, AppError> {
    let album =
        sqlx::query_as::<_, Album>("SELECT id, user_id, name, created_at FROM albums WHERE id = ?")
            .bind(&id)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(|| AppError::not_found("album not found"))?;
    if album.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let mut updated = 0_u64;
    for photo_id in request.photo_ids {
        let result = sqlx::query("UPDATE photos SET album_id = NULL WHERE id = ? AND album_id = ?")
            .bind(&photo_id)
            .bind(&id)
            .execute(&state.pool)
            .await?;
        updated += result.rows_affected();
    }
    Ok(Json(json!({ "updated": updated, "album_id": id })))
}

async fn list_shares(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    let shares = sqlx::query_as::<_, Share>(
        "SELECT s.id, s.photo_id, s.token, s.expires_at, s.created_at
         FROM shares s
         INNER JOIN photos p ON p.id = s.photo_id
         WHERE p.user_id = ? ORDER BY s.created_at DESC",
    )
    .bind(&user.id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": shares })))
}

async fn get_share_by_id(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Share>, AppError> {
    let share = sqlx::query_as::<_, Share>(
        "SELECT s.id, s.photo_id, s.token, s.expires_at, s.created_at
         FROM shares s
         INNER JOIN photos p ON p.id = s.photo_id
         WHERE s.id = ? AND p.user_id = ?",
    )
    .bind(&id)
    .bind(&user.id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("share not found"))?;
    Ok(Json(share))
}

async fn update_share(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<Value>,
) -> Result<Json<Share>, AppError> {
    let share = sqlx::query_as::<_, Share>(
        "SELECT s.id, s.photo_id, s.token, s.expires_at, s.created_at
         FROM shares s
         INNER JOIN photos p ON p.id = s.photo_id
         WHERE s.id = ? AND p.user_id = ?",
    )
    .bind(&id)
    .bind(&user.id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("share not found"))?;
    let expires_at = match request.get("expires_at") {
        Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_str()
                .ok_or_else(|| AppError::bad_request("expires_at must be a string or null"))?
                .to_string(),
        ),
        None => share.expires_at.clone(),
    };
    sqlx::query("UPDATE shares SET expires_at = ? WHERE id = ?")
        .bind(&expires_at)
        .bind(&share.id)
        .execute(&state.pool)
        .await?;
    let updated = sqlx::query_as::<_, Share>(
        "SELECT id, photo_id, token, expires_at, created_at FROM shares WHERE id = ?",
    )
    .bind(&share.id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(updated))
}

async fn delete_share(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let share = sqlx::query_as::<_, Share>(
        "SELECT s.id, s.photo_id, s.token, s.expires_at, s.created_at
         FROM shares s
         INNER JOIN photos p ON p.id = s.photo_id
         WHERE s.id = ? AND p.user_id = ?",
    )
    .bind(&id)
    .bind(&user.id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("share not found"))?;
    sqlx::query("DELETE FROM shares WHERE id = ?")
        .bind(&share.id)
        .execute(&state.pool)
        .await?;
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn user_stats(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    let photos = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM photos WHERE user_id = ?")
        .bind(&user.id)
        .fetch_one(&state.pool)
        .await?;
    let albums = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM albums WHERE user_id = ?")
        .bind(&user.id)
        .fetch_one(&state.pool)
        .await?;
    let shares = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM shares s INNER JOIN photos p ON p.id = s.photo_id WHERE p.user_id = ?",
    )
    .bind(&user.id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(
        json!({ "photos": photos, "albums": albums, "shares": shares }),
    ))
}

async fn user_groups(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    let groups = sqlx::query_as::<_, Group>(
        "SELECT g.id, g.name, g.permissions, g.created_at
         FROM `groups` g
         INNER JOIN user_groups ug ON ug.group_id = g.id
         WHERE ug.user_id = ? ORDER BY g.created_at DESC",
    )
    .bind(&user.id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": groups })))
}

async fn leave_user_group(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(group_id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let result = sqlx::query("DELETE FROM user_groups WHERE user_id = ? AND group_id = ?")
        .bind(&user.id)
        .bind(&group_id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("group membership not found"));
    }
    Ok(Json(json!({ "removed": true, "group_id": group_id })))
}

async fn user_capacities(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    let capacity = sqlx::query_as::<_, UserCapacity>(
        "SELECT user_id, capacity_bytes, used_bytes, expires_at, updated_at
         FROM user_capacities WHERE user_id = ?",
    )
    .bind(&user.id)
    .fetch_optional(&state.pool)
    .await?;
    let capacity = match capacity {
        Some(capacity) => capacity,
        None => UserCapacity {
            user_id: user.id.clone(),
            capacity_bytes: default_capacity_for_user(&user.id),
            used_bytes: sqlx::query_scalar::<_, i64>(
                "SELECT
                   (SELECT COALESCE(SUM(size), 0) FROM photos WHERE user_id = ?)
                 + (SELECT COALESCE(SUM(size), 0) FROM photo_trash WHERE user_id = ?)
                 + (SELECT COALESCE(SUM(size), 0) FROM upload_intents WHERE user_id = ?)",
            )
            .bind(&user.id)
            .bind(&user.id)
            .bind(&user.id)
            .fetch_one(&state.pool)
            .await?,
            expires_at: None,
            updated_at: now(),
        },
    };
    Ok(Json(json!({ "data": capacity })))
}

async fn delete_user_capacity(
    State(_state): State<AppState>,
    _user: AuthUser,
    AxumPath(_id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    Err(AppError::Forbidden)
}

#[cfg(test)]
async fn reserve_capacity(state: &AppState, user_id: &str, bytes: i64) -> Result<(), AppError> {
    let mut transaction = crate::db::begin_write(&state.pool).await?;
    let result =
        reserve_capacity_in_transaction(&mut transaction, is_mysql(state), user_id, bytes, &now())
            .await;
    transaction.commit().await?;
    result
}

async fn reserve_capacity_in_transaction(
    transaction: &mut Transaction<'_, Any>,
    mysql: bool,
    user_id: &str,
    bytes: i64,
    timestamp: &str,
) -> Result<(), AppError> {
    if bytes <= 0 {
        return Err(AppError::bad_request(
            "capacity reservation must be positive",
        ));
    }
    let insert_sql = if mysql {
        "INSERT IGNORE INTO user_capacities
         (user_id, capacity_bytes, used_bytes, expires_at, updated_at)
         VALUES (?, ?, (SELECT COALESCE(SUM(size), 0) FROM photos WHERE user_id = ?)
           + (SELECT COALESCE(SUM(size), 0) FROM photo_trash WHERE user_id = ?)
           + (SELECT COALESCE(SUM(size), 0) FROM upload_intents WHERE user_id = ?), NULL, ?)"
    } else {
        "INSERT OR IGNORE INTO user_capacities
         (user_id, capacity_bytes, used_bytes, expires_at, updated_at)
         VALUES (?, ?, (SELECT COALESCE(SUM(size), 0) FROM photos WHERE user_id = ?)
           + (SELECT COALESCE(SUM(size), 0) FROM photo_trash WHERE user_id = ?)
           + (SELECT COALESCE(SUM(size), 0) FROM upload_intents WHERE user_id = ?), NULL, ?)"
    };
    sqlx::query(insert_sql)
        .bind(user_id)
        .bind(default_capacity_for_user(user_id))
        .bind(user_id)
        .bind(user_id)
        .bind(user_id)
        .bind(timestamp)
        .execute(&mut **transaction)
        .await?;
    let result = sqlx::query(
        "UPDATE user_capacities
         SET used_bytes = used_bytes + ?, updated_at = ?
         WHERE user_id = ?
           AND capacity_bytes > 0
           AND used_bytes >= 0
           AND used_bytes + ? <= capacity_bytes
           AND (expires_at IS NULL OR expires_at > ?)",
    )
    .bind(bytes)
    .bind(timestamp)
    .bind(user_id)
    .bind(bytes)
    .bind(timestamp)
    .execute(&mut **transaction)
    .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::bad_request("user capacity exceeded"));
    }
    Ok(())
}

async fn release_capacity_in_transaction(
    transaction: &mut Transaction<'_, Any>,
    mysql: bool,
    user_id: &str,
    bytes: i64,
    timestamp: &str,
) -> Result<(), AppError> {
    let capacity_sql = if mysql {
        "UPDATE user_capacities
         SET used_bytes = GREATEST(used_bytes - ?, 0), updated_at = ?
         WHERE user_id = ?"
    } else {
        "UPDATE user_capacities
         SET used_bytes = MAX(used_bytes - ?, 0), updated_at = ?
         WHERE user_id = ?"
    };
    sqlx::query(capacity_sql)
        .bind(bytes)
        .bind(timestamp)
        .bind(user_id)
        .execute(&mut **transaction)
        .await?;
    Ok(())
}

async fn apply_plan_to_user_in_transaction(
    transaction: &mut Transaction<'_, Any>,
    mysql: bool,
    user_id: &str,
    plan_id: &str,
) -> Result<(), AppError> {
    let plan_sql = if mysql {
        "SELECT id, name, price_cents, capacity_bytes, duration_days, enabled, created_at
         FROM plans WHERE id = ? FOR UPDATE"
    } else {
        "SELECT id, name, price_cents, capacity_bytes, duration_days, enabled, created_at
         FROM plans WHERE id = ?"
    };
    let plan = sqlx::query_as::<_, Plan>(plan_sql)
        .bind(plan_id)
        .fetch_optional(&mut **transaction)
        .await?
        .ok_or_else(|| AppError::not_found("plan not found"))?;
    let capacity_select_sql = if mysql {
        "SELECT user_id, capacity_bytes, used_bytes, expires_at, updated_at
         FROM user_capacities WHERE user_id = ? FOR UPDATE"
    } else {
        "SELECT user_id, capacity_bytes, used_bytes, expires_at, updated_at
         FROM user_capacities WHERE user_id = ?"
    };
    let current = sqlx::query_as::<_, UserCapacity>(capacity_select_sql)
        .bind(user_id)
        .fetch_optional(&mut **transaction)
        .await?;
    let initial_used_bytes = match current.as_ref() {
        Some(value) => value.used_bytes,
        None => {
            sqlx::query_scalar::<_, i64>(
                "SELECT
                   (SELECT COALESCE(SUM(size), 0) FROM photos WHERE user_id = ?)
                 + (SELECT COALESCE(SUM(size), 0) FROM photo_trash WHERE user_id = ?)
                 + (SELECT COALESCE(SUM(size), 0) FROM upload_intents WHERE user_id = ?)",
            )
            .bind(user_id)
            .bind(user_id)
            .bind(user_id)
            .fetch_one(&mut **transaction)
            .await?
        }
    };
    let now_time = Utc::now();
    let base_time = current
        .as_ref()
        .and_then(|value| value.expires_at.as_deref())
        .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
        .map(|value| value.with_timezone(&Utc))
        .filter(|value| *value > now_time)
        .unwrap_or(now_time);
    let capacity_bytes = current
        .as_ref()
        .map(|value| value.capacity_bytes.max(plan.capacity_bytes))
        .unwrap_or(plan.capacity_bytes);
    let expires_at =
        (base_time + Duration::days(plan.duration_days)).to_rfc3339_opts(SecondsFormat::Secs, true);
    let capacity_sql = if mysql {
        "INSERT INTO user_capacities
         (user_id, capacity_bytes, used_bytes, expires_at, updated_at)
         VALUES (?, ?, ?, ?, ?)
         ON DUPLICATE KEY UPDATE
           capacity_bytes = VALUES(capacity_bytes),
           expires_at = VALUES(expires_at),
           updated_at = VALUES(updated_at)"
    } else {
        "INSERT INTO user_capacities
         (user_id, capacity_bytes, used_bytes, expires_at, updated_at)
         VALUES (?, ?, ?, ?, ?)
         ON CONFLICT(user_id) DO UPDATE SET
           capacity_bytes = excluded.capacity_bytes,
           expires_at = excluded.expires_at,
           updated_at = excluded.updated_at"
    };
    sqlx::query(capacity_sql)
        .bind(user_id)
        .bind(capacity_bytes)
        .bind(initial_used_bytes)
        .bind(expires_at)
        .bind(now())
        .execute(&mut **transaction)
        .await?;
    Ok(())
}

async fn create_share(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<ShareRequest>,
) -> Result<Json<Value>, AppError> {
    let photo_id = request
        .photo_id
        .or_else(|| request.ids.and_then(|ids| ids.into_iter().next()))
        .ok_or_else(|| AppError::bad_request("photo_id or ids is required"))?;
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&photo_id)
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
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&share.photo_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    let url = format!(
        "{}/api/v2/shares/{}/file",
        state.config.public_base_url, share.token
    );
    Ok(Json(json!({ "share": share, "photo": photo, "url": url })))
}

async fn share_file(
    State(state): State<AppState>,
    AxumPath(token): AxumPath<String>,
) -> Result<Response, AppError> {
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
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&share.photo_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    let bytes = state.storage.read(&photo.path).await?;
    Ok(([(header::CONTENT_TYPE, photo.mime)], Bytes::from(bytes)).into_response())
}

async fn share_photo_id(state: &AppState, token: &str) -> Result<String, AppError> {
    let share = sqlx::query_as::<_, Share>(
        "SELECT id, photo_id, token, expires_at, created_at FROM shares WHERE token = ?",
    )
    .bind(token)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("share not found"))?;
    if let Some(expires_at) = &share.expires_at {
        if expires_at < &now() {
            return Err(AppError::not_found("share expired"));
        }
    }
    Ok(share.photo_id)
}

async fn like_target(
    state: &AppState,
    user_id: &str,
    target_id: &str,
) -> Result<Json<Value>, AppError> {
    let insert_sql = if is_mysql(state) {
        "INSERT IGNORE INTO likes (id, user_id, photo_id, created_at) VALUES (?, ?, ?, ?)"
    } else {
        "INSERT OR IGNORE INTO likes (id, user_id, photo_id, created_at) VALUES (?, ?, ?, ?)"
    };
    sqlx::query(insert_sql)
        .bind(Uuid::new_v4().to_string())
        .bind(user_id)
        .bind(target_id)
        .bind(now())
        .execute(&state.pool)
        .await?;
    Ok(Json(json!({ "liked": true, "photo_id": target_id })))
}

async fn unlike_target(
    state: &AppState,
    user_id: &str,
    target_id: &str,
) -> Result<Json<Value>, AppError> {
    sqlx::query("DELETE FROM likes WHERE user_id = ? AND photo_id = ?")
        .bind(user_id)
        .bind(target_id)
        .execute(&state.pool)
        .await?;
    Ok(Json(json!({ "liked": false, "photo_id": target_id })))
}

async fn create_target_report(
    state: &AppState,
    user_id: &str,
    target_id: &str,
    reason: String,
) -> Result<Report, AppError> {
    let report = Report {
        id: Uuid::new_v4().to_string(),
        user_id: user_id.to_string(),
        photo_id: target_id.to_string(),
        reason,
        status: "open".to_string(),
        created_at: now(),
    };
    sqlx::query(
        "INSERT INTO reports (id, user_id, photo_id, reason, status, created_at)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&report.id)
    .bind(&report.user_id)
    .bind(&report.photo_id)
    .bind(&report.reason)
    .bind(&report.status)
    .bind(&report.created_at)
    .execute(&state.pool)
    .await?;
    Ok(report)
}

async fn share_photos(
    State(state): State<AppState>,
    AxumPath(token): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let photo_id = share_photo_id(&state, &token).await?;
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(photo_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    Ok(Json(json!({ "data": [photo] })))
}

async fn share_report(
    State(state): State<AppState>,
    AxumPath(token): AxumPath<String>,
    Json(request): Json<ReasonRequest>,
) -> Result<Json<Report>, AppError> {
    let photo_id = share_photo_id(&state, &token).await?;
    Ok(Json(
        create_target_report(&state, "anonymous", &photo_id, request.reason).await?,
    ))
}

async fn share_like(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(token): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let photo_id = share_photo_id(&state, &token).await?;
    like_target(&state, &user.id, &photo_id).await
}

async fn share_unlike(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(token): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let photo_id = share_photo_id(&state, &token).await?;
    unlike_target(&state, &user.id, &photo_id).await
}

async fn explore_photos(
    State(state): State<AppState>,
    Query(query): Query<ExploreQuery>,
) -> Result<Json<Value>, AppError> {
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(50).clamp(1, 100);
    let offset = (page - 1) * per_page;
    let mut builder = QueryBuilder::<sqlx::Any>::new(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos
         WHERE (album_id IS NULL OR NOT EXISTS (
             SELECT 1 FROM albums
             WHERE albums.id = photos.album_id AND albums.password_hash IS NOT NULL
         ))",
    );
    if let Some(search) = query.search.filter(|value| !value.trim().is_empty()) {
        builder.push(" AND filename LIKE ");
        builder.push_bind(format!("%{}%", search.trim()));
    }
    builder.push(" ORDER BY created_at DESC LIMIT ");
    builder.push_bind(per_page);
    builder.push(" OFFSET ");
    builder.push_bind(offset);
    let photos = builder
        .build_query_as::<Photo>()
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(json!({
        "data": photos,
        "meta": { "page": page, "per_page": per_page }
    })))
}

async fn explore_users(
    State(state): State<AppState>,
    Query(query): Query<ExploreQuery>,
) -> Result<Json<Value>, AppError> {
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(50).clamp(1, 100);
    let offset = (page - 1) * per_page;
    let mut builder = QueryBuilder::<sqlx::Any>::new(
        "SELECT id, email, name, role, created_at FROM users WHERE 1 = 1",
    );
    if let Some(search) = query.search.filter(|value| !value.trim().is_empty()) {
        builder.push(" AND name LIKE ");
        builder.push_bind(format!("%{}%", search.trim()));
    }
    builder.push(" ORDER BY created_at DESC LIMIT ");
    builder.push_bind(per_page);
    builder.push(" OFFSET ");
    builder.push_bind(offset);
    let users = builder
        .build_query_as::<User>()
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(json!({
        "data": users,
        "meta": { "page": page, "per_page": per_page }
    })))
}

async fn explore_albums(
    State(state): State<AppState>,
    Query(query): Query<ExploreQuery>,
) -> Result<Json<Value>, AppError> {
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(50).clamp(1, 100);
    let offset = (page - 1) * per_page;
    let mut builder = QueryBuilder::<sqlx::Any>::new(
        "SELECT id, user_id, name, created_at FROM albums WHERE 1 = 1",
    );
    if let Some(search) = query.search.filter(|value| !value.trim().is_empty()) {
        builder.push(" AND name LIKE ");
        builder.push_bind(format!("%{}%", search.trim()));
    }
    builder.push(" ORDER BY created_at DESC LIMIT ");
    builder.push_bind(per_page);
    builder.push(" OFFSET ");
    builder.push_bind(offset);
    let albums = builder
        .build_query_as::<Album>()
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(json!({
        "data": albums,
        "meta": { "page": page, "per_page": per_page }
    })))
}

async fn resolve_user_id(state: &AppState, identifier: &str) -> Result<String, AppError> {
    sqlx::query_scalar::<_, String>(
        "SELECT id FROM users WHERE id = ? OR name = ? ORDER BY created_at ASC LIMIT 1",
    )
    .bind(identifier)
    .bind(identifier)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("user not found"))
}

async fn public_user(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let id = resolve_user_id(&state, &id).await?;
    let user = fetch_user(&state.pool, &id).await?;
    Ok(Json(json!({
        "id": user.id,
        "name": user.name,
        "role": user.role,
        "created_at": user.created_at
    })))
}

async fn public_user_photos(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let id = resolve_user_id(&state, &id).await?;
    let photos = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos
         WHERE user_id = ?
           AND (album_id IS NULL OR NOT EXISTS (
               SELECT 1 FROM albums
               WHERE albums.id = photos.album_id AND albums.password_hash IS NOT NULL
           ))
         ORDER BY created_at DESC",
    )
    .bind(&id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": photos })))
}

async fn public_user_albums(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let id = resolve_user_id(&state, &id).await?;
    let albums = sqlx::query_as::<_, Album>(
        "SELECT id, user_id, name, created_at
         FROM albums WHERE user_id = ? ORDER BY created_at DESC",
    )
    .bind(&id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": albums })))
}

async fn explore_user_report(
    State(state): State<AppState>,
    AxumPath(username): AxumPath<String>,
    Json(request): Json<ReasonRequest>,
) -> Result<Json<Report>, AppError> {
    let user_id = resolve_user_id(&state, &username).await?;
    Ok(Json(
        create_target_report(
            &state,
            "anonymous",
            &format!("user:{user_id}"),
            request.reason,
        )
        .await?,
    ))
}

async fn explore_album_report(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<ReasonRequest>,
) -> Result<Json<Report>, AppError> {
    let exists = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM albums WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.pool)
        .await?;
    if exists == 0 {
        return Err(AppError::not_found("album not found"));
    }
    Ok(Json(
        create_target_report(&state, "anonymous", &format!("album:{id}"), request.reason).await?,
    ))
}

async fn explore_album_like(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let exists = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM albums WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.pool)
        .await?;
    if exists == 0 {
        return Err(AppError::not_found("album not found"));
    }
    like_target(&state, &user.id, &format!("album:{id}")).await
}

async fn explore_album_unlike(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let exists = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM albums WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.pool)
        .await?;
    if exists == 0 {
        return Err(AppError::not_found("album not found"));
    }
    unlike_target(&state, &user.id, &format!("album:{id}")).await
}

async fn public_album(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Album>, AppError> {
    let album =
        sqlx::query_as::<_, Album>("SELECT id, user_id, name, created_at FROM albums WHERE id = ?")
            .bind(&id)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(|| AppError::not_found("album not found"))?;
    Ok(Json(album))
}

async fn public_album_photos(
    State(state): State<AppState>,
    OptionalAuthUser(user): OptionalAuthUser,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    ensure_album_access(&state, &id, user.as_ref(), &headers).await?;

    let photos = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE album_id = ? ORDER BY created_at DESC",
    )
    .bind(&id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": photos })))
}

async fn unlock_album(
    State(state): State<AppState>,
    OptionalAuthUser(user): OptionalAuthUser,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<AlbumPasswordRequest>,
) -> Result<Json<AlbumUnlockResponse>, AppError> {
    let mysql = is_mysql(&state);
    let mut transaction = crate::db::begin_write(&state.pool).await?;
    let album = lock_album_for_unlock(&mut transaction, mysql, &id).await?;
    let grant = verify_and_issue_grant(
        &state,
        &mut transaction,
        &album,
        user.as_ref(),
        &request.password,
    )
    .await?;
    let response = AlbumUnlockResponse {
        album_id: album.id,
        unlocked: true,
        grant,
    };
    transaction.commit().await?;
    Ok(Json(response))
}

async fn unlock_photo(
    State(state): State<AppState>,
    OptionalAuthUser(user): OptionalAuthUser,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<AlbumPasswordRequest>,
) -> Result<Json<AlbumUnlockResponse>, AppError> {
    let mysql = is_mysql(&state);
    let mut transaction = crate::db::begin_write(&state.pool).await?;
    if !mysql {
        let locked = sqlx::query("UPDATE photos SET album_id = album_id WHERE id = ?")
            .bind(&id)
            .execute(&mut *transaction)
            .await?;
        if locked.rows_affected() == 0 {
            return Err(AppError::not_found("photo not found"));
        }
    }
    let photo_sql = if mysql {
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ? FOR UPDATE"
    } else {
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?"
    };
    let photo = sqlx::query_as::<_, Photo>(photo_sql)
        .bind(&id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or_else(|| AppError::not_found("photo not found"))?;
    let album_id = photo
        .album_id
        .ok_or_else(|| AppError::bad_request("photo is not in an album"))?;
    let album = lock_album_for_unlock(&mut transaction, mysql, &album_id).await?;
    let grant = verify_and_issue_grant(
        &state,
        &mut transaction,
        &album,
        user.as_ref(),
        &request.password,
    )
    .await?;
    let response = AlbumUnlockResponse {
        album_id: album.id,
        unlocked: true,
        grant,
    };
    transaction.commit().await?;
    Ok(Json(response))
}

async fn lock_album_for_unlock(
    transaction: &mut Transaction<'_, Any>,
    mysql: bool,
    id: &str,
) -> Result<AlbumWithPassword, AppError> {
    if !mysql {
        let locked = sqlx::query("UPDATE albums SET password_hash = password_hash WHERE id = ?")
            .bind(id)
            .execute(&mut **transaction)
            .await?;
        if locked.rows_affected() == 0 {
            return Err(AppError::not_found("album not found"));
        }
    }
    let select_sql = if mysql {
        "SELECT id, user_id, password_hash FROM albums WHERE id = ? FOR UPDATE"
    } else {
        "SELECT id, user_id, password_hash FROM albums WHERE id = ?"
    };
    sqlx::query_as::<_, AlbumWithPassword>(select_sql)
        .bind(id)
        .fetch_optional(&mut **transaction)
        .await?
        .ok_or_else(|| AppError::not_found("album not found"))
}

async fn verify_and_issue_grant(
    state: &AppState,
    transaction: &mut Transaction<'_, Any>,
    album: &AlbumWithPassword,
    user: Option<&AuthUser>,
    password: &str,
) -> Result<AlbumGrantResponse, AppError> {
    if has_album_owner_access(album, user) || album.password_hash.is_none() {
        return Err(AppError::bad_request("album does not require unlocking"));
    }
    verify_album_password(album.password_hash.as_deref(), Some(password))?;
    let current_hash =
        sqlx::query_scalar::<_, Option<String>>("SELECT password_hash FROM albums WHERE id = ?")
            .bind(&album.id)
            .fetch_one(&mut **transaction)
            .await?;
    if current_hash.as_deref() != album.password_hash.as_deref() {
        return Err(AppError::bad_request(
            "album password changed during unlock",
        ));
    }
    issue_album_grant_in_transaction(state, transaction, &album.id).await
}

async fn fetch_album_with_password(
    state: &AppState,
    id: &str,
) -> Result<AlbumWithPassword, AppError> {
    sqlx::query_as::<_, AlbumWithPassword>(
        "SELECT id, user_id, password_hash FROM albums WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("album not found"))
}

fn has_album_owner_access(album: &AlbumWithPassword, user: Option<&AuthUser>) -> bool {
    user.is_some_and(|user| user.id == album.user_id || user.is_admin())
}

async fn issue_album_grant_in_transaction(
    state: &AppState,
    transaction: &mut Transaction<'_, Any>,
    album_id: &str,
) -> Result<AlbumGrantResponse, AppError> {
    let token = new_token();
    let created_at = Utc::now();
    let expires_at = created_at + Duration::seconds(state.config.album_grant_ttl_seconds.max(1));
    let expires_at = expires_at.to_rfc3339_opts(SecondsFormat::Secs, true);
    sqlx::query(
        "INSERT INTO album_grants (token_hash, album_id, expires_at, created_at)
         VALUES (?, ?, ?, ?)",
    )
    .bind(token_hash(&token))
    .bind(album_id)
    .bind(&expires_at)
    .bind(created_at.to_rfc3339_opts(SecondsFormat::Secs, true))
    .execute(&mut **transaction)
    .await?;
    Ok(AlbumGrantResponse { token, expires_at })
}

async fn validate_album_grant(
    state: &AppState,
    album_id: &str,
    token: &str,
) -> Result<(), AppError> {
    validate_album_grant_at(&state.pool, album_id, token, &now()).await
}

async fn validate_album_grant_at(
    pool: &DbPool,
    album_id: &str,
    token: &str,
    current: &str,
) -> Result<(), AppError> {
    if token.len() != 64 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(AppError::bad_request("album password is incorrect"));
    }
    let grant = sqlx::query_scalar::<_, String>(
        "SELECT expires_at FROM album_grants
         WHERE token_hash = ? AND album_id = ? AND expires_at > ?",
    )
    .bind(token_hash(token))
    .bind(album_id)
    .bind(current)
    .fetch_optional(pool)
    .await?;
    if grant.is_none() {
        return Err(AppError::bad_request("album password is incorrect"));
    }
    Ok(())
}

async fn ensure_album_access(
    state: &AppState,
    album_id: &str,
    user: Option<&AuthUser>,
    headers: &HeaderMap,
) -> Result<(), AppError> {
    let album = fetch_album_with_password(state, album_id).await?;
    if has_album_owner_access(&album, user) || album.password_hash.is_none() {
        return Ok(());
    }
    let token = headers
        .get(ALBUM_GRANT_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| AppError::bad_request("album password is required"))?;
    validate_album_grant(state, album_id, token).await
}

fn verify_album_password(
    password_hash: Option<&str>,
    password: Option<&str>,
) -> Result<(), AppError> {
    let Some(password_hash) = password_hash else {
        return Ok(());
    };
    let password = password
        .filter(|password| !password.is_empty())
        .ok_or_else(|| AppError::bad_request("album password is required"))?;
    if !verify_password(password, password_hash) {
        return Err(AppError::bad_request("album password is incorrect"));
    }
    Ok(())
}

async fn ensure_photo_album_access(
    state: &AppState,
    photo: &Photo,
    user: Option<&AuthUser>,
    headers: &HeaderMap,
) -> Result<(), AppError> {
    let Some(album_id) = photo.album_id.as_deref() else {
        return Ok(());
    };
    ensure_album_access(state, album_id, user, headers).await
}

async fn create_job(
    state: &AppState,
    user_id: &str,
    kind: &str,
    payload: &Value,
) -> Result<String, AppError> {
    let mut transaction = crate::db::begin_write(&state.pool).await?;
    let id = insert_job_in_transaction(&mut transaction, user_id, kind, payload).await?;
    transaction.commit().await?;
    publish_job(state, &id).await;
    Ok(id)
}

async fn insert_job_in_transaction(
    transaction: &mut Transaction<'_, Any>,
    user_id: &str,
    kind: &str,
    payload: &Value,
) -> Result<String, AppError> {
    let id = Uuid::new_v4().to_string();
    let timestamp = now();
    sqlx::query(
        "INSERT INTO jobs (id, user_id, kind, status, payload, created_at, updated_at)
         VALUES (?, ?, ?, 'queued', ?, ?, ?)",
    )
    .bind(&id)
    .bind(user_id)
    .bind(kind)
    .bind(payload.to_string())
    .bind(&timestamp)
    .bind(&timestamp)
    .execute(&mut **transaction)
    .await?;
    Ok(id)
}

async fn publish_job(state: &AppState, id: &str) {
    if let Some(redis) = &state.redis {
        let mut connection = redis.clone();
        let result: Result<String, redis::RedisError> = connection
            .xadd("lsky:queue:jobs", "*", &[("job_id", id)])
            .await;
        if let Err(error) = result {
            tracing::warn!(%error, job_id = %id, "failed to publish job to Redis Streams");
        }
    }
}

async fn requeue_logical_job(
    transaction: &mut Transaction<'_, Any>,
    user_id: &str,
    kind: &str,
    mysql: bool,
    payload_key: &str,
    payload: &Value,
) -> Result<String, AppError> {
    if !payload.is_object() {
        return Err(AppError::bad_request("job payload must be an object"));
    }
    let logical_id = payload
        .get(payload_key)
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("logical job id is missing"))?;
    let select_sql = if mysql {
        "SELECT id, payload FROM jobs WHERE kind = ? ORDER BY created_at DESC, id DESC FOR UPDATE"
    } else {
        "SELECT id, payload FROM jobs WHERE kind = ? ORDER BY created_at DESC, id DESC"
    };
    let rows = sqlx::query_as::<_, (String, String)>(select_sql)
        .bind(kind)
        .fetch_all(&mut **transaction)
        .await?;
    let mut matching = rows.into_iter().filter(|(_, payload)| {
        serde_json::from_str::<Value>(payload)
            .ok()
            .and_then(|value| {
                value
                    .get(payload_key)
                    .and_then(Value::as_str)
                    .map(|value| value == logical_id)
            })
            .unwrap_or(false)
    });
    let timestamp = now();
    let Some((job_id, existing_payload)) = matching.next() else {
        let job_id = Uuid::new_v4().to_string();
        insert_retry_job(transaction, &job_id, user_id, kind, payload, &timestamp).await?;
        return Ok(job_id);
    };
    for (stale_id, _) in matching {
        sqlx::query(
            "UPDATE jobs
             SET status = 'failed', run_at = NULL, lease_owner = NULL,
                 lease_expires_at = NULL, generation = generation + 1, updated_at = ?
             WHERE id = ? AND status IN ('queued', 'running')",
        )
        .bind(&timestamp)
        .bind(stale_id)
        .execute(&mut **transaction)
        .await?;
    }
    let merged_payload = merge_retry_payload(&existing_payload, payload).to_string();
    let updated = sqlx::query(
        "UPDATE jobs
         SET status = 'queued', run_at = NULL, lease_owner = NULL,
             lease_expires_at = NULL, generation = generation + 1, payload = ?, updated_at = ?
         WHERE id = ?",
    )
    .bind(&merged_payload)
    .bind(&timestamp)
    .bind(&job_id)
    .execute(&mut **transaction)
    .await?;
    if updated.rows_affected() == 0 {
        let new_job_id = Uuid::new_v4().to_string();
        insert_retry_job(transaction, &new_job_id, user_id, kind, payload, &timestamp).await?;
        return Ok(new_job_id);
    }
    Ok(job_id)
}

fn merge_retry_payload(existing: &str, incoming: &Value) -> Value {
    let mut merged = serde_json::from_str::<Value>(existing).unwrap_or_else(|_| json!({}));
    if !merged.is_object() {
        merged = json!({});
    }
    if let (Some(target), Some(source)) = (merged.as_object_mut(), incoming.as_object()) {
        for (key, value) in source {
            target.insert(key.clone(), value.clone());
        }
    }
    merged
}

async fn insert_retry_job(
    transaction: &mut Transaction<'_, Any>,
    job_id: &str,
    user_id: &str,
    kind: &str,
    payload: &Value,
    timestamp: &str,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO jobs (id, user_id, kind, status, payload, created_at, updated_at)
         VALUES (?, ?, ?, 'queued', ?, ?, ?)",
    )
    .bind(job_id)
    .bind(user_id)
    .bind(kind)
    .bind(payload.to_string())
    .bind(timestamp)
    .bind(timestamp)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

fn request_photo_id(request: &Value) -> Result<String, AppError> {
    request
        .get("photo_id")
        .or_else(|| request.get("image_id"))
        .or_else(|| request.get("id"))
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .ok_or_else(|| AppError::bad_request("photo_id is required"))
}

async fn legacy_ai_task(
    state: AppState,
    user: AuthUser,
    request: Value,
    kind: &str,
) -> Result<Json<AiTask>, AppError> {
    let photo_id = request_photo_id(&request)?;
    create_ai_task(
        State(state),
        user,
        AxumPath(photo_id),
        Json(AiTaskRequest {
            kind: kind.to_string(),
        }),
    )
    .await
}

async fn legacy_ai_enhance(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<Value>,
) -> Result<Json<AiTask>, AppError> {
    legacy_ai_task(state, user, request, "enhance").await
}

async fn legacy_ai_tags(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<Value>,
) -> Result<Json<AiTask>, AppError> {
    legacy_ai_task(state, user, request, "tags").await
}

async fn legacy_ai_description(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<Value>,
) -> Result<Json<AiTask>, AppError> {
    legacy_ai_task(state, user, request, "description").await
}

async fn public_ai_drivers(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let drivers = sqlx::query_as::<_, AiDriver>(
        "SELECT id, name, driver, config, enabled, created_at
         FROM ai_drivers WHERE enabled = 1 ORDER BY created_at ASC",
    )
    .fetch_all(&state.pool)
    .await?;
    let data: Vec<Value> = drivers
        .into_iter()
        .map(|driver| json!({ "id": driver.id, "name": driver.name, "driver": driver.driver }))
        .collect();
    Ok(Json(json!({ "data": data })))
}

async fn list_jobs(
    State(state): State<AppState>,
    user: AuthUser,
    Query(query): Query<JobQuery>,
) -> Result<Json<Value>, AppError> {
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(50).clamp(1, 100);
    let offset = (page - 1) * per_page;
    let mut builder = QueryBuilder::<sqlx::Any>::new(
        "SELECT id, user_id, kind, status, payload, created_at, updated_at
         FROM jobs WHERE user_id = ",
    );
    builder.push_bind(&user.id);
    if let Some(status) = query.status.filter(|value| !value.trim().is_empty()) {
        builder.push(" AND status = ");
        builder.push_bind(status.trim().to_string());
    }
    if let Some(kind) = query.kind.filter(|value| !value.trim().is_empty()) {
        builder.push(" AND kind = ");
        builder.push_bind(kind.trim().to_string());
    }
    builder.push(" ORDER BY created_at DESC LIMIT ");
    builder.push_bind(per_page);
    builder.push(" OFFSET ");
    builder.push_bind(offset);
    let jobs = builder
        .build_query_as::<Job>()
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(json!({
        "data": jobs,
        "meta": { "page": page, "per_page": per_page }
    })))
}

async fn create_ai_task(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(photo_id): AxumPath<String>,
    Json(request): Json<AiTaskRequest>,
) -> Result<Json<AiTask>, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&photo_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    if photo.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let task = AiTask {
        id: Uuid::new_v4().to_string(),
        user_id: user.id.clone(),
        photo_id,
        kind: request.kind,
        status: "queued".to_string(),
        result: None,
        created_at: now(),
        updated_at: now(),
    };
    sqlx::query(
        "INSERT INTO ai_tasks (id, user_id, photo_id, kind, status, result, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&task.id)
    .bind(&task.user_id)
    .bind(&task.photo_id)
    .bind(&task.kind)
    .bind(&task.status)
    .bind(&task.result)
    .bind(&task.created_at)
    .bind(&task.updated_at)
    .execute(&state.pool)
    .await?;
    create_job(
        &state,
        &user.id,
        "ai_task",
        &json!({ "task_id": task.id, "photo_id": task.photo_id, "kind": task.kind }),
    )
    .await?;
    Ok(Json(task))
}

async fn list_ai_tasks(
    State(state): State<AppState>,
    user: AuthUser,
    Query(query): Query<JobQuery>,
) -> Result<Json<Value>, AppError> {
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(50).clamp(1, 100);
    let offset = (page - 1) * per_page;
    let mut builder = QueryBuilder::<sqlx::Any>::new(
        "SELECT id, user_id, photo_id, kind, status, result, created_at, updated_at
         FROM ai_tasks WHERE user_id = ",
    );
    builder.push_bind(&user.id);
    if let Some(status) = query.status.filter(|value| !value.trim().is_empty()) {
        builder.push(" AND status = ");
        builder.push_bind(status.trim().to_string());
    }
    if let Some(kind) = query.kind.filter(|value| !value.trim().is_empty()) {
        builder.push(" AND kind = ");
        builder.push_bind(kind.trim().to_string());
    }
    builder.push(" ORDER BY created_at DESC LIMIT ");
    builder.push_bind(per_page);
    builder.push(" OFFSET ");
    builder.push_bind(offset);
    let tasks = builder
        .build_query_as::<AiTask>()
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(json!({
        "data": tasks,
        "meta": { "page": page, "per_page": per_page }
    })))
}

async fn get_user_ai_task(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<AiTask>, AppError> {
    let task = sqlx::query_as::<_, AiTask>(
        "SELECT id, user_id, photo_id, kind, status, result, created_at, updated_at
         FROM ai_tasks WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("AI task not found"))?;
    if task.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    Ok(Json(task))
}

async fn create_scan_task(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(photo_id): AxumPath<String>,
) -> Result<Json<ScanTask>, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&photo_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    if photo.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let task = ScanTask {
        id: Uuid::new_v4().to_string(),
        user_id: user.id.clone(),
        photo_id,
        status: "queued".to_string(),
        result: None,
        created_at: now(),
        updated_at: now(),
    };
    sqlx::query(
        "INSERT INTO scan_tasks (id, user_id, photo_id, status, result, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&task.id)
    .bind(&task.user_id)
    .bind(&task.photo_id)
    .bind(&task.status)
    .bind(&task.result)
    .bind(&task.created_at)
    .bind(&task.updated_at)
    .execute(&state.pool)
    .await?;
    create_job(
        &state,
        &user.id,
        "scan_photo",
        &json!({ "task_id": task.id, "photo_id": task.photo_id }),
    )
    .await?;
    Ok(Json(task))
}

async fn list_scan_tasks(
    State(state): State<AppState>,
    user: AuthUser,
    Query(query): Query<JobQuery>,
) -> Result<Json<Value>, AppError> {
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(50).clamp(1, 100);
    let offset = (page - 1) * per_page;
    let mut builder = QueryBuilder::<sqlx::Any>::new(
        "SELECT id, user_id, photo_id, status, result, created_at, updated_at
         FROM scan_tasks WHERE user_id = ",
    );
    builder.push_bind(&user.id);
    if let Some(status) = query.status.filter(|value| !value.trim().is_empty()) {
        builder.push(" AND status = ");
        builder.push_bind(status.trim().to_string());
    }
    builder.push(" ORDER BY created_at DESC LIMIT ");
    builder.push_bind(per_page);
    builder.push(" OFFSET ");
    builder.push_bind(offset);
    let tasks = builder
        .build_query_as::<ScanTask>()
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(json!({
        "data": tasks,
        "meta": { "page": page, "per_page": per_page }
    })))
}

async fn get_user_scan_task(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<ScanTask>, AppError> {
    let task = sqlx::query_as::<_, ScanTask>(
        "SELECT id, user_id, photo_id, status, result, created_at, updated_at
         FROM scan_tasks WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("scan task not found"))?;
    if task.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    Ok(Json(task))
}

async fn create_export(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<ExportRequest>,
) -> Result<Json<PhotoExport>, AppError> {
    let export = PhotoExport {
        id: Uuid::new_v4().to_string(),
        user_id: user.id.clone(),
        format: request.format,
        status: "queued".to_string(),
        file_path: None,
        error: None,
        created_at: now(),
        updated_at: now(),
    };
    sqlx::query(
        "INSERT INTO photo_exports
         (id, user_id, format, status, file_path, error, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&export.id)
    .bind(&export.user_id)
    .bind(&export.format)
    .bind(&export.status)
    .bind(&export.file_path)
    .bind(&export.error)
    .bind(&export.created_at)
    .bind(&export.updated_at)
    .execute(&state.pool)
    .await?;
    create_job(
        &state,
        &user.id,
        "photo_export",
        &json!({ "export_id": export.id, "format": export.format }),
    )
    .await?;
    Ok(Json(export))
}

async fn list_exports(
    State(state): State<AppState>,
    user: AuthUser,
    Query(query): Query<JobQuery>,
) -> Result<Json<Value>, AppError> {
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(50).clamp(1, 100);
    let offset = (page - 1) * per_page;
    let mut builder = QueryBuilder::<sqlx::Any>::new(
        "SELECT id, user_id, format, status, file_path, error, created_at, updated_at
         FROM photo_exports WHERE user_id = ",
    );
    builder.push_bind(&user.id);
    if let Some(status) = query.status.filter(|value| !value.trim().is_empty()) {
        builder.push(" AND status = ");
        builder.push_bind(status.trim().to_string());
    }
    builder.push(" ORDER BY created_at DESC LIMIT ");
    builder.push_bind(per_page);
    builder.push(" OFFSET ");
    builder.push_bind(offset);
    let exports = builder
        .build_query_as::<PhotoExport>()
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(json!({
        "data": exports,
        "meta": { "page": page, "per_page": per_page }
    })))
}

async fn get_user_export(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<PhotoExport>, AppError> {
    let export = sqlx::query_as::<_, PhotoExport>(
        "SELECT id, user_id, format, status, file_path, error, created_at, updated_at
         FROM photo_exports WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("export not found"))?;
    if export.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    Ok(Json(export))
}

async fn download_export(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Response, AppError> {
    let export = sqlx::query_as::<_, PhotoExport>(
        "SELECT id, user_id, format, status, file_path, error, created_at, updated_at
         FROM photo_exports WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("export not found"))?;
    if export.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let file_path = export
        .file_path
        .ok_or_else(|| AppError::bad_request("export is not ready"))?;
    let bytes = state.storage.read(&file_path).await?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/zip".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{}.zip\"", export.id),
            ),
        ],
        Bytes::from(bytes),
    )
        .into_response())
}

async fn list_themes(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let themes = sqlx::query_as::<_, Theme>(
        "SELECT id, name, version, enabled, config, created_at
         FROM themes WHERE enabled = 1 ORDER BY created_at DESC",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": themes })))
}

async fn get_theme(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Theme>, AppError> {
    let theme = sqlx::query_as::<_, Theme>(
        "SELECT id, name, version, enabled, config, created_at
         FROM themes WHERE id = ? AND enabled = 1",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("theme not found"))?;
    Ok(Json(theme))
}

async fn admin_themes(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let themes = sqlx::query_as::<_, Theme>(
        "SELECT id, name, version, enabled, config, created_at
         FROM themes ORDER BY created_at DESC",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": themes })))
}

async fn export_theme(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let theme = sqlx::query_as::<_, Theme>(
        "SELECT id, name, version, enabled, config, created_at
         FROM themes WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("theme not found"))?;
    let config: Value = serde_json::from_str(&theme.config).unwrap_or(Value::Null);
    Ok(Json(json!({
        "name": theme.name,
        "version": theme.version,
        "config": config
    })))
}

async fn delete_theme(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let result = sqlx::query("DELETE FROM themes WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("theme not found"));
    }
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn create_theme(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<ThemeRequest>,
) -> Result<Json<Theme>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let theme = Theme {
        id: Uuid::new_v4().to_string(),
        name: request.name,
        version: request.version,
        enabled: 1,
        config: request.config.to_string(),
        created_at: now(),
    };
    sqlx::query(
        "INSERT INTO themes (id, name, version, enabled, config, created_at)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&theme.id)
    .bind(&theme.name)
    .bind(&theme.version)
    .bind(theme.enabled)
    .bind(&theme.config)
    .bind(&theme.created_at)
    .execute(&state.pool)
    .await?;
    Ok(Json(theme))
}

async fn list_plans(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let plans = sqlx::query_as::<_, Plan>(
        "SELECT id, name, price_cents, capacity_bytes, duration_days, enabled, created_at
         FROM plans WHERE enabled = 1 ORDER BY price_cents ASC",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": plans })))
}

async fn get_public_plan(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Plan>, AppError> {
    let plan = sqlx::query_as::<_, Plan>(
        "SELECT id, name, price_cents, capacity_bytes, duration_days, enabled, created_at
         FROM plans WHERE id = ? AND enabled = 1",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("plan not found"))?;
    Ok(Json(plan))
}

async fn admin_plans(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let plans = sqlx::query_as::<_, Plan>(
        "SELECT id, name, price_cents, capacity_bytes, duration_days, enabled, created_at
         FROM plans ORDER BY created_at DESC",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": plans })))
}

async fn get_plan(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Plan>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let plan = sqlx::query_as::<_, Plan>(
        "SELECT id, name, price_cents, capacity_bytes, duration_days, enabled, created_at
         FROM plans WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("plan not found"))?;
    Ok(Json(plan))
}

async fn delete_plan(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let result = sqlx::query("DELETE FROM plans WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("plan not found"));
    }
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn update_plan(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<PlanRequest>,
) -> Result<Json<Plan>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    if request.price_cents < 0 || request.capacity_bytes < 0 || request.duration_days <= 0 {
        return Err(AppError::bad_request("plan values are invalid"));
    }
    let result = sqlx::query(
        "UPDATE plans
         SET name = ?, price_cents = ?, capacity_bytes = ?, duration_days = ?
         WHERE id = ?",
    )
    .bind(&request.name)
    .bind(request.price_cents)
    .bind(request.capacity_bytes)
    .bind(request.duration_days)
    .bind(&id)
    .execute(&state.pool)
    .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("plan not found"));
    }
    let plan = sqlx::query_as::<_, Plan>(
        "SELECT id, name, price_cents, capacity_bytes, duration_days, enabled, created_at
         FROM plans WHERE id = ?",
    )
    .bind(&id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(plan))
}

async fn admin_coupons(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let coupons = sqlx::query_as::<_, Coupon>(
        "SELECT id, code, discount_cents, enabled, expires_at, max_uses, used_count, per_user_limit, created_at
         FROM coupons ORDER BY created_at DESC",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": coupons })))
}

async fn get_coupon(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Coupon>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let coupon = sqlx::query_as::<_, Coupon>(
        "SELECT id, code, discount_cents, enabled, expires_at, max_uses, used_count, per_user_limit, created_at
         FROM coupons WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("coupon not found"))?;
    Ok(Json(coupon))
}

async fn create_coupon(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<CouponRequest>,
) -> Result<Json<Coupon>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    if request.code.trim().is_empty() || request.discount_cents < 0 {
        return Err(AppError::bad_request("coupon values are invalid"));
    }
    let coupon = Coupon {
        id: Uuid::new_v4().to_string(),
        code: request.code.trim().to_string(),
        discount_cents: request.discount_cents,
        enabled: 1,
        expires_at: request.expires_at,
        max_uses: request.max_uses.unwrap_or(0),
        used_count: 0,
        per_user_limit: request.per_user_limit.unwrap_or(0),
        created_at: now(),
    };
    sqlx::query(
        "INSERT INTO coupons
         (id, code, discount_cents, enabled, expires_at, max_uses, used_count, per_user_limit, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&coupon.id)
    .bind(&coupon.code)
    .bind(coupon.discount_cents)
    .bind(coupon.enabled)
    .bind(&coupon.expires_at)
    .bind(coupon.max_uses)
    .bind(coupon.used_count)
    .bind(coupon.per_user_limit)
    .bind(&coupon.created_at)
    .execute(&state.pool)
    .await?;
    Ok(Json(coupon))
}

async fn delete_coupon(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let result = sqlx::query("DELETE FROM coupons WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("coupon not found"));
    }
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn admin_coupon_redemptions(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let redemptions = sqlx::query_as::<_, CouponRedemption>(
        "SELECT id, coupon_id, user_id, order_id, created_at
         FROM coupon_redemptions WHERE coupon_id = ?
         ORDER BY created_at DESC",
    )
    .bind(&id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": redemptions })))
}

async fn create_plan(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<PlanRequest>,
) -> Result<Json<Plan>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    if request.price_cents < 0 || request.capacity_bytes < 0 || request.duration_days <= 0 {
        return Err(AppError::bad_request("plan values are invalid"));
    }
    let plan = Plan {
        id: Uuid::new_v4().to_string(),
        name: request.name,
        price_cents: request.price_cents,
        capacity_bytes: request.capacity_bytes,
        duration_days: request.duration_days,
        enabled: 1,
        created_at: now(),
    };
    sqlx::query(
        "INSERT INTO plans (id, name, price_cents, capacity_bytes, duration_days, enabled, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&plan.id)
    .bind(&plan.name)
    .bind(plan.price_cents)
    .bind(plan.capacity_bytes)
    .bind(plan.duration_days)
    .bind(plan.enabled)
    .bind(&plan.created_at)
    .execute(&state.pool)
    .await?;
    Ok(Json(plan))
}

async fn preview_order(
    State(state): State<AppState>,
    _user: AuthUser,
    Json(request): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let plan_id = request
        .get("plan_id")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("plan_id is required"))?;
    let plan = sqlx::query_as::<_, Plan>(
        "SELECT id, name, price_cents, capacity_bytes, duration_days, enabled, created_at
         FROM plans WHERE id = ? AND enabled = 1",
    )
    .bind(plan_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("plan not found"))?;
    let coupon_code = request
        .get("coupon_code")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty());
    let coupon = if let Some(code) = coupon_code {
        sqlx::query_as::<_, Coupon>(
            "SELECT id, code, discount_cents, enabled, expires_at, max_uses, used_count, per_user_limit, created_at
             FROM coupons WHERE code = ? AND enabled = 1",
        )
        .bind(code)
        .fetch_optional(&state.pool)
        .await?
    } else {
        None
    };
    let discount_cents = coupon
        .as_ref()
        .map(|coupon| coupon.discount_cents.min(plan.price_cents).max(0))
        .unwrap_or(0);
    let amount_cents = plan.price_cents - discount_cents;
    Ok(Json(json!({
        "plan": plan,
        "coupon": coupon,
        "discount_cents": discount_cents,
        "amount_cents": amount_cents
    })))
}

async fn create_order(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<OrderRequest>,
) -> Result<Json<Order>, AppError> {
    let plan = sqlx::query_as::<_, Plan>(
        "SELECT id, name, price_cents, capacity_bytes, duration_days, enabled, created_at
         FROM plans WHERE id = ? AND enabled = 1",
    )
    .bind(&request.plan_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("plan not found"))?;
    let mut amount_cents = plan.price_cents;
    let mut coupon_id: Option<String> = None;
    if let Some(code) = request.coupon_code.filter(|value| !value.trim().is_empty()) {
        let coupon = sqlx::query_as::<_, Coupon>(
            "SELECT id, code, discount_cents, enabled, expires_at, max_uses, used_count, per_user_limit, created_at
             FROM coupons WHERE code = ? AND enabled = 1",
        )
        .bind(code.trim())
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::bad_request("coupon is invalid"))?;
        if let Some(expires_at) = &coupon.expires_at {
            if expires_at < &now() {
                return Err(AppError::bad_request("coupon expired"));
            }
        }
        if coupon.max_uses > 0 && coupon.used_count >= coupon.max_uses {
            return Err(AppError::bad_request("coupon usage limit reached"));
        }
        if coupon.per_user_limit > 0 {
            let used_by_user = sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM coupon_redemptions
                 WHERE coupon_id = ? AND user_id = ?",
            )
            .bind(&coupon.id)
            .bind(&user.id)
            .fetch_one(&state.pool)
            .await?;
            if used_by_user >= coupon.per_user_limit {
                return Err(AppError::bad_request("coupon per-user limit reached"));
            }
        }
        amount_cents = (amount_cents - coupon.discount_cents).max(0);
        coupon_id = Some(coupon.id);
    }
    let order = Order {
        id: Uuid::new_v4().to_string(),
        user_id: user.id.clone(),
        plan_id: plan.id,
        amount_cents,
        status: "pending".to_string(),
        created_at: now(),
        updated_at: now(),
    };
    sqlx::query(
        "INSERT INTO orders (id, user_id, plan_id, amount_cents, status, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&order.id)
    .bind(&order.user_id)
    .bind(&order.plan_id)
    .bind(order.amount_cents)
    .bind(&order.status)
    .bind(&order.created_at)
    .bind(&order.updated_at)
    .execute(&state.pool)
    .await?;
    if let Some(coupon_id) = coupon_id {
        sqlx::query("UPDATE coupons SET used_count = used_count + 1 WHERE id = ?")
            .bind(&coupon_id)
            .execute(&state.pool)
            .await?;
        sqlx::query(
            "INSERT INTO coupon_redemptions (id, coupon_id, user_id, order_id, created_at)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(coupon_id)
        .bind(&user.id)
        .bind(&order.id)
        .bind(now())
        .execute(&state.pool)
        .await?;
    }
    create_job(
        &state,
        &user.id,
        "order_pending",
        &json!({ "order_id": order.id, "amount_cents": order.amount_cents }),
    )
    .await?;
    Ok(Json(order))
}

async fn list_orders(
    State(state): State<AppState>,
    user: AuthUser,
    Query(query): Query<OrderQuery>,
) -> Result<Json<Value>, AppError> {
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(50).clamp(1, 100);
    let offset = (page - 1) * per_page;
    let mut builder = QueryBuilder::<sqlx::Any>::new(
        "SELECT id, user_id, plan_id, amount_cents, status, created_at, updated_at
         FROM orders WHERE user_id = ",
    );
    builder.push_bind(&user.id);
    if let Some(status) = query.status.filter(|value| !value.trim().is_empty()) {
        builder.push(" AND status = ");
        builder.push_bind(status.trim().to_string());
    }
    builder.push(" ORDER BY created_at DESC LIMIT ");
    builder.push_bind(per_page);
    builder.push(" OFFSET ");
    builder.push_bind(offset);
    let orders = builder
        .build_query_as::<Order>()
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(json!({
        "data": orders,
        "meta": { "page": page, "per_page": per_page }
    })))
}

async fn get_order(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Order>, AppError> {
    let order = sqlx::query_as::<_, Order>(
        "SELECT id, user_id, plan_id, amount_cents, status, created_at, updated_at
         FROM orders WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("order not found"))?;
    if order.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    Ok(Json(order))
}

async fn delete_own_order(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let order = sqlx::query_as::<_, Order>(
        "SELECT id, user_id, plan_id, amount_cents, status, created_at, updated_at
         FROM orders WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("order not found"))?;
    if order.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    sqlx::query("DELETE FROM payment_completions WHERE order_id = ?")
        .bind(&order.id)
        .execute(&state.pool)
        .await?;
    sqlx::query("DELETE FROM order_payments WHERE order_id = ?")
        .bind(&order.id)
        .execute(&state.pool)
        .await?;
    sqlx::query("DELETE FROM orders WHERE id = ?")
        .bind(&order.id)
        .execute(&state.pool)
        .await?;
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn pending_payment_for_update(
    transaction: &mut Transaction<'_, Any>,
    mysql: bool,
    order_id: &str,
    provider: &str,
) -> Result<Option<OrderPayment>, AppError> {
    let select_sql = if mysql {
        "SELECT id, order_id, provider, transaction_id, amount_cents, status, created_at
         FROM order_payments
         WHERE order_id = ? AND provider = ? AND status = 'pending'
         ORDER BY created_at DESC LIMIT 1 FOR UPDATE"
    } else {
        "SELECT id, order_id, provider, transaction_id, amount_cents, status, created_at
         FROM order_payments
         WHERE order_id = ? AND provider = ? AND status = 'pending'
         ORDER BY created_at DESC LIMIT 1"
    };
    Ok(sqlx::query_as::<_, OrderPayment>(select_sql)
        .bind(order_id)
        .bind(provider)
        .fetch_optional(&mut **transaction)
        .await?)
}

async fn pay_order(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(order_id): AxumPath<String>,
    Json(request): Json<PayRequest>,
) -> Result<Json<Value>, AppError> {
    let order = sqlx::query_as::<_, Order>(
        "SELECT id, user_id, plan_id, amount_cents, status, created_at, updated_at
         FROM orders WHERE id = ?",
    )
    .bind(&order_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("order not found"))?;
    if order.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    if order.status == "paid" {
        return Ok(Json(json!({ "order": order, "idempotent": true })));
    }
    if order.status != "pending" {
        return Err(AppError::bad_request("only pending orders can be paid"));
    }
    let provider = request.provider.trim().to_string();
    let driver = configured_payment_driver(&state, &provider).await?;
    let checkout_lock = payment_checkout_lock(&order.id, &provider);
    let _checkout_guard = checkout_lock.lock().await;
    let mysql = is_mysql(&state);

    let mut transaction = crate::db::begin_write(&state.pool).await?;
    let order = lock_order(&mut transaction, mysql, &order.id).await?;
    if order.user_id != user.id && !user.is_admin() {
        transaction.rollback().await?;
        return Err(AppError::Forbidden);
    }
    if order.status == "paid" {
        transaction.commit().await?;
        return Ok(Json(json!({ "order": order, "idempotent": true })));
    }
    if order.status != "pending" {
        transaction.rollback().await?;
        return Err(AppError::bad_request("only pending orders can be paid"));
    }
    if let Some(payment) =
        pending_payment_for_update(&mut transaction, mysql, &order.id, &provider).await?
    {
        transaction.commit().await?;
        return Ok(Json(json!({
            "order": order,
            "payment": payment,
            "idempotent": true,
            "requires_callback": true
        })));
    }
    transaction.commit().await?;

    let transaction_id = payment_transaction_id(&driver, &provider, &order).await?;

    let mut transaction = crate::db::begin_write(&state.pool).await?;
    let order = lock_order(&mut transaction, mysql, &order.id).await?;
    if order.user_id != user.id && !user.is_admin() {
        transaction.rollback().await?;
        return Err(AppError::Forbidden);
    }
    if order.status == "paid" {
        let completion = sqlx::query_as::<_, (String, String, String, String)>(
            "SELECT order_id, payment_id, provider, transaction_id
             FROM payment_completions WHERE order_id = ?",
        )
        .bind(&order.id)
        .fetch_optional(&mut *transaction)
        .await?;
        if let Some((_, payment_id, completed_provider, completed_transaction_id)) = completion {
            if completed_provider != provider || completed_transaction_id != transaction_id {
                transaction.rollback().await?;
                return Err(AppError::bad_request(
                    "payment transaction conflicts with an existing completion",
                ));
            }
            let order_id = order.id.clone();
            transaction.commit().await?;
            return payment_response(&state, &order_id, &payment_id, true).await;
        }
        transaction.commit().await?;
        return Ok(Json(json!({ "order": order, "idempotent": true })));
    }
    if order.status != "pending" {
        transaction.rollback().await?;
        return Err(AppError::bad_request("only pending orders can be paid"));
    }
    if let Some(payment) =
        pending_payment_for_update(&mut transaction, mysql, &order.id, &provider).await?
    {
        transaction.commit().await?;
        return Ok(Json(json!({
            "order": order,
            "payment": payment,
            "idempotent": true,
            "requires_callback": true
        })));
    }
    let transaction_exists = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM order_payments WHERE provider = ? AND transaction_id = ?",
    )
    .bind(&provider)
    .bind(&transaction_id)
    .fetch_one(&mut *transaction)
    .await?;
    if transaction_exists > 0 {
        transaction.rollback().await?;
        return Err(AppError::bad_request("payment transaction already exists"));
    }
    let payment = OrderPayment {
        id: Uuid::new_v4().to_string(),
        order_id: order.id.clone(),
        provider,
        transaction_id,
        amount_cents: order.amount_cents,
        status: "pending".to_string(),
        created_at: now(),
    };
    sqlx::query(
        "INSERT INTO order_payments
         (id, order_id, provider, transaction_id, amount_cents, status, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&payment.id)
    .bind(&payment.order_id)
    .bind(&payment.provider)
    .bind(&payment.transaction_id)
    .bind(payment.amount_cents)
    .bind(&payment.status)
    .bind(&payment.created_at)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(Json(json!({
        "order": order,
        "payment": payment,
        "requires_callback": true
    })))
}

async fn cancel_order(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(order_id): AxumPath<String>,
) -> Result<Json<Order>, AppError> {
    let order = sqlx::query_as::<_, Order>(
        "SELECT id, user_id, plan_id, amount_cents, status, created_at, updated_at
         FROM orders WHERE id = ?",
    )
    .bind(&order_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("order not found"))?;
    if order.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    if order.status != "pending" {
        return Err(AppError::bad_request(
            "only pending orders can be cancelled",
        ));
    }
    sqlx::query("UPDATE orders SET status = 'cancelled', updated_at = ? WHERE id = ?")
        .bind(now())
        .bind(&order.id)
        .execute(&state.pool)
        .await?;
    let updated = sqlx::query_as::<_, Order>(
        "SELECT id, user_id, plan_id, amount_cents, status, created_at, updated_at
         FROM orders WHERE id = ?",
    )
    .bind(&order.id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(updated))
}

async fn refund_order(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(order_id): AxumPath<String>,
) -> Result<Json<Order>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let order = sqlx::query_as::<_, Order>(
        "SELECT id, user_id, plan_id, amount_cents, status, created_at, updated_at
         FROM orders WHERE id = ?",
    )
    .bind(&order_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("order not found"))?;
    if order.status != "paid" {
        return Err(AppError::bad_request("only paid orders can be refunded"));
    }
    sqlx::query("UPDATE orders SET status = 'refunded', updated_at = ? WHERE id = ?")
        .bind(now())
        .bind(&order.id)
        .execute(&state.pool)
        .await?;
    sqlx::query("UPDATE order_payments SET status = 'refunded' WHERE order_id = ?")
        .bind(&order.id)
        .execute(&state.pool)
        .await?;
    let updated = sqlx::query_as::<_, Order>(
        "SELECT id, user_id, plan_id, amount_cents, status, created_at, updated_at
         FROM orders WHERE id = ?",
    )
    .bind(&order.id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(updated))
}

async fn payment_callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, AppError> {
    let request = parse_payment_callback_body(&body)?;
    verify_payment_callback_signature(&state, &request.provider, &headers, &body, None).await?;
    process_payment_callback(&state, request).await
}

async fn process_payment_callback(
    state: &AppState,
    request: PaymentCallbackRequest,
) -> Result<Json<Value>, AppError> {
    validate_payment_callback_fields(&request)?;
    let mysql = is_mysql(state);
    let mut transaction = crate::db::begin_write(&state.pool).await?;
    let order = lock_order(&mut transaction, mysql, &request.order_id).await?;
    if request.amount_cents != Some(order.amount_cents) {
        transaction.rollback().await?;
        return Err(AppError::bad_request(
            "payment callback amount does not match the order",
        ));
    }
    let completions = sqlx::query_as::<_, (String, String, String, String)>(
        "SELECT order_id, payment_id, provider, transaction_id
         FROM payment_completions
         WHERE order_id = ? OR (provider = ? AND transaction_id = ?)",
    )
    .bind(&order.id)
    .bind(request.provider.trim())
    .bind(request.transaction_id.trim())
    .fetch_all(&mut *transaction)
    .await?;
    if !completions.is_empty() {
        let matching = completions.len() == 1
            && completions[0].0 == order.id
            && completions[0].2 == request.provider.trim()
            && completions[0].3 == request.transaction_id.trim()
            && order.status == "paid";
        if matching {
            let payment_id = completions[0].1.clone();
            let order_id = order.id.clone();
            transaction.commit().await?;
            return payment_response(state, &order_id, &payment_id, true).await;
        }
        transaction.rollback().await?;
        return Err(AppError::bad_request(
            "payment transaction conflicts with an existing completion",
        ));
    }
    if order.status != "pending" {
        transaction.rollback().await?;
        return Err(AppError::bad_request(
            "only pending orders can accept a successful payment",
        ));
    }
    let payment_select_sql = if mysql {
        "SELECT id, order_id, provider, transaction_id, amount_cents, status, created_at
         FROM order_payments
         WHERE order_id = ? AND provider = ? AND transaction_id = ? FOR UPDATE"
    } else {
        "SELECT id, order_id, provider, transaction_id, amount_cents, status, created_at
         FROM order_payments
         WHERE order_id = ? AND provider = ? AND transaction_id = ?"
    };
    let existing_payment = sqlx::query_as::<_, OrderPayment>(payment_select_sql)
        .bind(&order.id)
        .bind(request.provider.trim())
        .bind(request.transaction_id.trim())
        .fetch_optional(&mut *transaction)
        .await?;
    if let Some(payment) = &existing_payment {
        if payment.status != "pending" || payment.amount_cents != order.amount_cents {
            transaction.rollback().await?;
            return Err(AppError::bad_request("payment transaction is not pending"));
        }
    }
    let mismatched_pending = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM order_payments
         WHERE order_id = ? AND provider = ? AND status = 'pending' AND transaction_id <> ?",
    )
    .bind(&order.id)
    .bind(request.provider.trim())
    .bind(request.transaction_id.trim())
    .fetch_one(&mut *transaction)
    .await?;
    if mismatched_pending > 0 {
        transaction.rollback().await?;
        return Err(AppError::bad_request(
            "payment transaction does not match the pending payment",
        ));
    }
    let order_id = order.id.clone();
    let payment_was_pending = existing_payment.is_some();
    let payment = existing_payment.unwrap_or_else(|| OrderPayment {
        id: Uuid::new_v4().to_string(),
        order_id: order.id.clone(),
        provider: request.provider.trim().to_string(),
        transaction_id: request.transaction_id.trim().to_string(),
        amount_cents: order.amount_cents,
        status: "pending".to_string(),
        created_at: now(),
    });
    let payment = OrderPayment {
        status: "succeeded".to_string(),
        ..payment
    };
    let outcome = async {
        if payment_was_pending {
            let updated_payment = sqlx::query(
                "UPDATE order_payments SET status = 'succeeded'
                 WHERE id = ? AND status = 'pending'",
            )
            .bind(&payment.id)
            .execute(&mut *transaction)
            .await?;
            if updated_payment.rows_affected() != 1 {
                return Err(AppError::bad_request(
                    "pending payment changed during callback",
                ));
            }
        } else {
            sqlx::query(
                "INSERT INTO order_payments
                 (id, order_id, provider, transaction_id, amount_cents, status, created_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&payment.id)
            .bind(&payment.order_id)
            .bind(&payment.provider)
            .bind(&payment.transaction_id)
            .bind(payment.amount_cents)
            .bind(&payment.status)
            .bind(&payment.created_at)
            .execute(&mut *transaction)
            .await?;
        }
        sqlx::query(
            "INSERT INTO payment_completions
             (order_id, payment_id, provider, transaction_id, created_at)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(&order.id)
        .bind(&payment.id)
        .bind(&payment.provider)
        .bind(&payment.transaction_id)
        .bind(&payment.created_at)
        .execute(&mut *transaction)
        .await?;
        let updated = sqlx::query(
            "UPDATE orders SET status = 'paid', updated_at = ?
             WHERE id = ? AND status = 'pending'",
        )
        .bind(now())
        .bind(&order.id)
        .execute(&mut *transaction)
        .await?;
        if updated.rows_affected() != 1 {
            return Err(AppError::bad_request("order status changed during payment"));
        }
        apply_plan_to_user_in_transaction(&mut transaction, mysql, &order.user_id, &order.plan_id)
            .await?;
        let job_id = insert_job_in_transaction(
            &mut transaction,
            &order.user_id,
            "payment_received",
            &json!({ "order_id": &order.id, "payment_id": &payment.id }),
        )
        .await?;
        Ok::<String, AppError>(job_id)
    }
    .await;
    let job_id = match outcome {
        Ok(job_id) => job_id,
        Err(error) => {
            transaction.rollback().await?;
            if is_payment_unique_violation(&error) {
                return Err(AppError::bad_request("payment transaction already exists"));
            }
            return Err(error);
        }
    };
    transaction.commit().await?;
    publish_job(state, &job_id).await;
    payment_response(state, &order_id, &payment.id, false).await
}

fn validate_payment_callback_fields(request: &PaymentCallbackRequest) -> Result<(), AppError> {
    if request.order_id.trim().is_empty()
        || request.provider.trim().is_empty()
        || request.transaction_id.trim().is_empty()
    {
        return Err(AppError::bad_request(
            "order_id, provider, and transaction_id are required",
        ));
    }
    let successful = request.status.as_deref().is_some_and(|status| {
        matches!(
            status.trim().to_ascii_lowercase().as_str(),
            "succeeded" | "success" | "paid" | "trade_success" | "trade_finished"
        )
    });
    if !successful {
        return Err(AppError::bad_request(
            "payment callback status is not successful",
        ));
    }
    if request.amount_cents.is_none() {
        return Err(AppError::bad_request(
            "payment callback amount_cents is required",
        ));
    }
    Ok(())
}

async fn lock_order(
    transaction: &mut Transaction<'_, Any>,
    mysql: bool,
    order_id: &str,
) -> Result<Order, AppError> {
    if !mysql {
        let locked = sqlx::query("UPDATE orders SET updated_at = updated_at WHERE id = ?")
            .bind(order_id)
            .execute(&mut **transaction)
            .await?;
        if locked.rows_affected() == 0 {
            return Err(AppError::not_found("order not found"));
        }
    }
    let select_sql = if mysql {
        "SELECT id, user_id, plan_id, amount_cents, status, created_at, updated_at
         FROM orders WHERE id = ? FOR UPDATE"
    } else {
        "SELECT id, user_id, plan_id, amount_cents, status, created_at, updated_at
         FROM orders WHERE id = ?"
    };
    sqlx::query_as::<_, Order>(select_sql)
        .bind(order_id)
        .fetch_optional(&mut **transaction)
        .await?
        .ok_or_else(|| AppError::not_found("order not found"))
}

fn is_payment_unique_violation(error: &AppError) -> bool {
    let message = error.to_string().to_ascii_lowercase();
    message.contains("unique constraint") || message.contains("duplicate entry")
}

async fn payment_response(
    state: &AppState,
    order_id: &str,
    payment_id: &str,
    idempotent: bool,
) -> Result<Json<Value>, AppError> {
    let order = sqlx::query_as::<_, Order>(
        "SELECT id, user_id, plan_id, amount_cents, status, created_at, updated_at
         FROM orders WHERE id = ?",
    )
    .bind(order_id)
    .fetch_one(&state.pool)
    .await?;
    let payment = sqlx::query_as::<_, OrderPayment>(
        "SELECT id, order_id, provider, transaction_id, amount_cents, status, created_at
         FROM order_payments WHERE id = ?",
    )
    .bind(payment_id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(json!({
        "order": order,
        "payment": payment,
        "idempotent": idempotent
    })))
}

async fn payment_callback_compat(
    State(state): State<AppState>,
    AxumPath((provider, out_trade_no)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, AppError> {
    let fallback_payload = format!("{provider}:{out_trade_no}");
    verify_payment_callback_signature(&state, &provider, &headers, &body, Some(&fallback_payload))
        .await?;
    let mut request = if body.is_empty() {
        legacy_payment_callback_request(&state, &provider, &out_trade_no).await?
    } else {
        parse_payment_callback_body(&body)?
    };
    if request.order_id.trim() != out_trade_no {
        return Err(AppError::bad_request(
            "payment callback order does not match the path",
        ));
    }
    if !request.provider.trim().is_empty() && request.provider.trim() != provider {
        return Err(AppError::bad_request(
            "payment callback provider does not match the path",
        ));
    }
    request.provider = provider;
    process_payment_callback(&state, request).await
}

async fn legacy_payment_callback_request(
    state: &AppState,
    provider: &str,
    out_trade_no: &str,
) -> Result<PaymentCallbackRequest, AppError> {
    let order = sqlx::query_as::<_, Order>(
        "SELECT id, user_id, plan_id, amount_cents, status, created_at, updated_at
         FROM orders WHERE id = ?",
    )
    .bind(out_trade_no)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("order not found"))?;
    let pending = sqlx::query_as::<_, OrderPayment>(
        "SELECT id, order_id, provider, transaction_id, amount_cents, status, created_at
         FROM order_payments
         WHERE order_id = ? AND provider = ? AND status = 'pending'
         ORDER BY created_at DESC",
    )
    .bind(&order.id)
    .bind(provider)
    .fetch_all(&state.pool)
    .await?;
    if pending.len() > 1 {
        return Err(AppError::bad_request(
            "legacy payment callback has ambiguous pending payments",
        ));
    }
    let payment = if let Some(payment) = pending.into_iter().next() {
        payment
    } else {
        let completed = sqlx::query_as::<_, OrderPayment>(
            "SELECT p.id, p.order_id, p.provider, p.transaction_id, p.amount_cents, p.status, p.created_at
             FROM payment_completions c
             JOIN order_payments p ON p.id = c.payment_id
             WHERE c.order_id = ? AND c.provider = ?",
        )
        .bind(&order.id)
        .bind(provider)
        .fetch_all(&state.pool)
        .await?;
        if completed.len() != 1 {
            return Err(AppError::bad_request(
                "legacy payment callback requires one pending or completed payment",
            ));
        }
        completed
            .into_iter()
            .next()
            .ok_or_else(|| AppError::bad_request("payment not found"))?
    };
    Ok(PaymentCallbackRequest {
        order_id: order.id,
        provider: provider.to_string(),
        transaction_id: payment.transaction_id,
        status: Some("succeeded".to_string()),
        amount_cents: Some(payment.amount_cents),
    })
}

async fn payment_callback_provider(
    State(state): State<AppState>,
    AxumPath(provider): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, AppError> {
    let mut request = parse_payment_callback_body(&body)?;
    request.provider = provider;
    verify_payment_callback_signature(&state, &request.provider, &headers, &body, None).await?;
    process_payment_callback(&state, request).await
}

fn parse_payment_callback_body(body: &[u8]) -> Result<PaymentCallbackRequest, AppError> {
    serde_json::from_slice(body)
        .map_err(|error| AppError::bad_request(format!("invalid payment callback body: {error}")))
}

async fn configured_payment_driver(
    state: &AppState,
    provider: &str,
) -> Result<PaymentDriver, AppError> {
    let provider = provider.trim();
    if provider.is_empty() {
        return Err(AppError::bad_request("payment provider is required"));
    }
    let mut drivers = sqlx::query_as::<_, PaymentDriver>(
        "SELECT id, name, driver, config, enabled, created_at
         FROM payment_drivers
         WHERE enabled = 1 AND (driver = ? OR name = ?)",
    )
    .bind(provider)
    .bind(provider)
    .fetch_all(&state.pool)
    .await?;
    if drivers.len() != 1 {
        return Err(AppError::bad_request(if drivers.is_empty() {
            "payment provider is not configured"
        } else {
            "payment provider configuration is ambiguous"
        }));
    }
    drivers
        .pop()
        .ok_or_else(|| AppError::bad_request("payment provider is not configured"))
}

async fn verify_payment_callback_signature(
    state: &AppState,
    provider: &str,
    headers: &HeaderMap,
    body: &[u8],
    fallback_payload: Option<&str>,
) -> Result<(), AppError> {
    let driver = configured_payment_driver(state, provider).await?;
    let config: Value = serde_json::from_str(&driver.config)
        .map_err(|error| AppError::bad_request(format!("invalid payment config: {error}")))?;
    let secret = payment_signature_secret(&config, &driver.driver).ok_or_else(|| {
        AppError::bad_request("payment callback signing secret is not configured")
    })?;
    let signature = payment_signature_header(headers, &config)
        .ok_or_else(|| AppError::bad_request("payment callback signature is required"))?;
    let payload = if body.is_empty() {
        fallback_payload.unwrap_or("").as_bytes()
    } else {
        body
    };
    let expected = hex::encode(hmac_sha256(secret.as_bytes(), payload));
    let provided = signature
        .trim()
        .strip_prefix("sha256=")
        .unwrap_or(signature.trim())
        .to_ascii_lowercase();
    if !constant_time_eq(expected.as_bytes(), provided.as_bytes()) {
        return Err(AppError::Unauthorized);
    }
    Ok(())
}

fn payment_signature_secret<'a>(config: &'a Value, driver: &str) -> Option<&'a str> {
    for key in [
        "webhook_secret",
        "signature_secret",
        "signature_key",
        "signing_secret",
        "secret",
    ] {
        if let Some(secret) = config.get(key).and_then(Value::as_str) {
            if !secret.is_empty() {
                return Some(secret);
            }
        }
    }
    if let Some(secret) = config
        .get("webhook")
        .and_then(|value| value.get("secret"))
        .and_then(Value::as_str)
    {
        if !secret.is_empty() {
            return Some(secret);
        }
    }
    if driver != "stripe" {
        if let Some(secret) = config.get("secret_key").and_then(Value::as_str) {
            if !secret.is_empty() {
                return Some(secret);
            }
        }
    }
    None
}

fn payment_signature_header(headers: &HeaderMap, config: &Value) -> Option<String> {
    let mut names = Vec::new();
    if let Some(name) = config.get("signature_header").and_then(Value::as_str) {
        names.push(name);
    }
    names.extend([
        "x-signature",
        "x-oneimg-signature",
        "x-payment-signature",
        "x-hub-signature-256",
        "x-signature-256",
    ]);
    names
        .into_iter()
        .find_map(|name| headers.get(name).and_then(|value| value.to_str().ok()))
        .map(str::to_string)
}

fn hmac_sha256(key: &[u8], payload: &[u8]) -> [u8; 32] {
    const BLOCK_SIZE: usize = 64;
    let mut key_block = [0u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let digest = Sha256::digest(key);
        key_block[..digest.len()].copy_from_slice(&digest);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let mut inner_pad = [0u8; BLOCK_SIZE];
    let mut outer_pad = [0u8; BLOCK_SIZE];
    for index in 0..BLOCK_SIZE {
        inner_pad[index] = key_block[index] ^ 0x36;
        outer_pad[index] = key_block[index] ^ 0x5c;
    }
    let mut inner = Sha256::new();
    inner.update(inner_pad);
    inner.update(payload);
    let inner_hash = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(outer_pad);
    outer.update(inner_hash);
    outer.finalize().into()
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right)
        .fold(0u8, |difference, (left, right)| difference | (left ^ right))
        == 0
}

async fn payment_transaction_id(
    driver: &PaymentDriver,
    provider: &str,
    order: &Order,
) -> Result<String, AppError> {
    let config: Value = serde_json::from_str(&driver.config)
        .map_err(|error| AppError::bad_request(format!("invalid payment config: {error}")))?;
    let checkout_url = config
        .get("checkout_url")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("payment checkout_url is required"))?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|error| AppError::internal(error.to_string()))?;
    let idempotency_key = format!(
        "oneimg-checkout-{}",
        hex::encode(Sha256::digest(
            format!("{}:{provider}", order.id).as_bytes()
        ))
    );
    let response = if driver.driver == "stripe" {
        let secret_key = config
            .get("secret_key")
            .and_then(Value::as_str)
            .ok_or_else(|| AppError::bad_request("stripe secret_key is required"))?;
        client
            .post(checkout_url)
            .header("Idempotency-Key", &idempotency_key)
            .bearer_auth(secret_key)
            .form(&[
                ("amount", order.amount_cents.to_string()),
                (
                    "currency",
                    config
                        .get("currency")
                        .and_then(Value::as_str)
                        .unwrap_or("usd")
                        .to_string(),
                ),
                ("metadata[order_id]", order.id.clone()),
            ])
            .send()
            .await
    } else {
        client
            .post(checkout_url)
            .header("Idempotency-Key", &idempotency_key)
            .json(&json!({
                "order_id": order.id,
                "amount_cents": order.amount_cents,
                "provider": provider,
                "driver": driver.driver,
                "config": config
            }))
            .send()
            .await
    }
    .map_err(|error| AppError::internal(error.to_string()))?;
    if !response.status().is_success() {
        return Err(AppError::internal(format!(
            "payment provider returned {}",
            response.status()
        )));
    }
    let body: Value = response
        .json()
        .await
        .map_err(|error| AppError::internal(error.to_string()))?;
    body.get("transaction_id")
        .or_else(|| body.get("id"))
        .or_else(|| body.get("trade_no"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| AppError::internal("payment provider returned no transaction_id"))
}

async fn list_order_payments(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(order_id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let order = sqlx::query_as::<_, Order>(
        "SELECT id, user_id, plan_id, amount_cents, status, created_at, updated_at
         FROM orders WHERE id = ?",
    )
    .bind(&order_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("order not found"))?;
    if order.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let payments = sqlx::query_as::<_, OrderPayment>(
        "SELECT id, order_id, provider, transaction_id, amount_cents, status, created_at
         FROM order_payments WHERE order_id = ? ORDER BY created_at DESC",
    )
    .bind(&order_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": payments })))
}

async fn list_notices(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let notices = sqlx::query_as::<_, Notice>(
        "SELECT id, title, content, enabled, created_at
         FROM notices WHERE enabled = 1 ORDER BY created_at DESC",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": notices })))
}

async fn get_notice(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Notice>, AppError> {
    let notice = sqlx::query_as::<_, Notice>(
        "SELECT id, title, content, enabled, created_at
         FROM notices WHERE id = ? AND enabled = 1",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("notice not found"))?;
    Ok(Json(notice))
}

async fn list_pages(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let pages = sqlx::query_as::<_, Page>(
        "SELECT id, slug, title, content, enabled, created_at
         FROM pages WHERE enabled = 1 ORDER BY created_at DESC",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": pages })))
}

async fn get_page(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Page>, AppError> {
    let page = sqlx::query_as::<_, Page>(
        "SELECT id, slug, title, content, enabled, created_at
         FROM pages WHERE id = ? AND enabled = 1",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("page not found"))?;
    Ok(Json(page))
}

async fn list_feedback(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    let feedback = sqlx::query_as::<_, Feedback>(
        "SELECT id, user_id, content, status, created_at
         FROM feedbacks WHERE user_id = ? ORDER BY created_at DESC",
    )
    .bind(&user.id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": feedback })))
}

async fn create_feedback(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<TextRequest>,
) -> Result<Json<Feedback>, AppError> {
    if request.content.trim().is_empty() {
        return Err(AppError::bad_request("feedback content is required"));
    }
    let feedback = Feedback {
        id: Uuid::new_v4().to_string(),
        user_id: user.id,
        content: request.content,
        status: "open".to_string(),
        created_at: now(),
    };
    sqlx::query(
        "INSERT INTO feedbacks (id, user_id, content, status, created_at)
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(&feedback.id)
    .bind(&feedback.user_id)
    .bind(&feedback.content)
    .bind(&feedback.status)
    .bind(&feedback.created_at)
    .execute(&state.pool)
    .await?;
    Ok(Json(feedback))
}

async fn list_tickets(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    let tickets = sqlx::query_as::<_, Ticket>(
        "SELECT id, user_id, subject, status, created_at, updated_at
         FROM tickets WHERE user_id = ? ORDER BY created_at DESC",
    )
    .bind(&user.id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": tickets })))
}

async fn get_ticket(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Ticket>, AppError> {
    let ticket = sqlx::query_as::<_, Ticket>(
        "SELECT id, user_id, subject, status, created_at, updated_at
         FROM tickets WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("ticket not found"))?;
    if ticket.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    Ok(Json(ticket))
}

async fn delete_own_ticket(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let ticket = sqlx::query_as::<_, Ticket>(
        "SELECT id, user_id, subject, status, created_at, updated_at
         FROM tickets WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("ticket not found"))?;
    if ticket.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    sqlx::query("DELETE FROM ticket_replies WHERE ticket_id = ?")
        .bind(&ticket.id)
        .execute(&state.pool)
        .await?;
    sqlx::query("DELETE FROM tickets WHERE id = ?")
        .bind(&ticket.id)
        .execute(&state.pool)
        .await?;
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn create_ticket(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<TicketRequest>,
) -> Result<Json<Ticket>, AppError> {
    let subject = request.subject.or(request.title).unwrap_or_default();
    if subject.trim().is_empty() {
        return Err(AppError::bad_request("ticket subject is required"));
    }
    let ticket = Ticket {
        id: Uuid::new_v4().to_string(),
        user_id: user.id,
        subject,
        status: "open".to_string(),
        created_at: now(),
        updated_at: now(),
    };
    sqlx::query(
        "INSERT INTO tickets (id, user_id, subject, status, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&ticket.id)
    .bind(&ticket.user_id)
    .bind(&ticket.subject)
    .bind(&ticket.status)
    .bind(&ticket.created_at)
    .bind(&ticket.updated_at)
    .execute(&state.pool)
    .await?;
    Ok(Json(ticket))
}

async fn list_ticket_replies(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(ticket_id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let ticket = sqlx::query_as::<_, Ticket>(
        "SELECT id, user_id, subject, status, created_at, updated_at
         FROM tickets WHERE id = ?",
    )
    .bind(&ticket_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("ticket not found"))?;
    if ticket.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let replies = sqlx::query_as::<_, TicketReply>(
        "SELECT id, ticket_id, user_id, content, created_at
         FROM ticket_replies WHERE ticket_id = ? ORDER BY created_at ASC",
    )
    .bind(&ticket_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": replies })))
}

async fn close_ticket(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(ticket_id): AxumPath<String>,
) -> Result<Json<Ticket>, AppError> {
    let ticket = sqlx::query_as::<_, Ticket>(
        "SELECT id, user_id, subject, status, created_at, updated_at
         FROM tickets WHERE id = ?",
    )
    .bind(&ticket_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("ticket not found"))?;
    if ticket.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    sqlx::query("UPDATE tickets SET status = 'closed', updated_at = ? WHERE id = ?")
        .bind(now())
        .bind(&ticket.id)
        .execute(&state.pool)
        .await?;
    let updated = sqlx::query_as::<_, Ticket>(
        "SELECT id, user_id, subject, status, created_at, updated_at
         FROM tickets WHERE id = ?",
    )
    .bind(&ticket.id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(updated))
}

async fn create_ticket_reply(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(ticket_id): AxumPath<String>,
    Json(request): Json<TextRequest>,
) -> Result<Json<TicketReply>, AppError> {
    let ticket = sqlx::query_as::<_, Ticket>(
        "SELECT id, user_id, subject, status, created_at, updated_at
         FROM tickets WHERE id = ?",
    )
    .bind(&ticket_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("ticket not found"))?;
    if ticket.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    if request.content.trim().is_empty() {
        return Err(AppError::bad_request("reply content is required"));
    }
    let reply = TicketReply {
        id: Uuid::new_v4().to_string(),
        ticket_id: ticket.id,
        user_id: user.id,
        content: request.content,
        created_at: now(),
    };
    sqlx::query(
        "INSERT INTO ticket_replies (id, ticket_id, user_id, content, created_at)
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(&reply.id)
    .bind(&reply.ticket_id)
    .bind(&reply.user_id)
    .bind(&reply.content)
    .bind(&reply.created_at)
    .execute(&state.pool)
    .await?;
    Ok(Json(reply))
}

async fn like_photo(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(photo_id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let exists = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM photos WHERE id = ?")
        .bind(&photo_id)
        .fetch_one(&state.pool)
        .await?;
    if exists == 0 {
        return Err(AppError::not_found("photo not found"));
    }
    let insert_sql = if is_mysql(&state) {
        "INSERT IGNORE INTO likes (id, user_id, photo_id, created_at) VALUES (?, ?, ?, ?)"
    } else {
        "INSERT OR IGNORE INTO likes (id, user_id, photo_id, created_at) VALUES (?, ?, ?, ?)"
    };
    sqlx::query(insert_sql)
        .bind(Uuid::new_v4().to_string())
        .bind(&user.id)
        .bind(&photo_id)
        .bind(now())
        .execute(&state.pool)
        .await?;
    Ok(Json(json!({ "liked": true, "photo_id": photo_id })))
}

async fn unlike_photo(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(photo_id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    sqlx::query("DELETE FROM likes WHERE user_id = ? AND photo_id = ?")
        .bind(&user.id)
        .bind(&photo_id)
        .execute(&state.pool)
        .await?;
    Ok(Json(json!({ "liked": false, "photo_id": photo_id })))
}

async fn photo_likes(
    State(state): State<AppState>,
    OptionalAuthUser(user): OptionalAuthUser,
    AxumPath(photo_id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&photo_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    ensure_photo_album_access(&state, &photo, user.as_ref(), &headers).await?;
    let count = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM likes WHERE photo_id = ?")
        .bind(&photo_id)
        .fetch_one(&state.pool)
        .await?;
    Ok(Json(json!({ "photo_id": photo_id, "count": count })))
}

async fn public_photo(
    State(state): State<AppState>,
    OptionalAuthUser(user): OptionalAuthUser,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Json<Photo>, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    ensure_photo_album_access(&state, &photo, user.as_ref(), &headers).await?;
    Ok(Json(photo))
}

async fn explore_photo_report(
    State(state): State<AppState>,
    AxumPath(photo_id): AxumPath<String>,
    Json(request): Json<ReasonRequest>,
) -> Result<Json<Report>, AppError> {
    let exists = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM photos WHERE id = ?")
        .bind(&photo_id)
        .fetch_one(&state.pool)
        .await?;
    if exists == 0 {
        return Err(AppError::not_found("photo not found"));
    }
    let report = Report {
        id: Uuid::new_v4().to_string(),
        user_id: "anonymous".to_string(),
        photo_id,
        reason: request.reason,
        status: "open".to_string(),
        created_at: now(),
    };
    sqlx::query(
        "INSERT INTO reports (id, user_id, photo_id, reason, status, created_at)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&report.id)
    .bind(&report.user_id)
    .bind(&report.photo_id)
    .bind(&report.reason)
    .bind(&report.status)
    .bind(&report.created_at)
    .execute(&state.pool)
    .await?;
    Ok(Json(report))
}

async fn public_photo_file(
    State(state): State<AppState>,
    OptionalAuthUser(user): OptionalAuthUser,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    ensure_photo_album_access(&state, &photo, user.as_ref(), &headers).await?;
    let bytes = state.storage.read_public(&photo.path).await?;
    Ok(([(header::CONTENT_TYPE, photo.mime)], Bytes::from(bytes)).into_response())
}

async fn public_storage_file(
    State(state): State<AppState>,
    OptionalAuthUser(user): OptionalAuthUser,
    AxumPath(path): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if !crate::storage::is_safe_storage_key(&path) {
        return Err(AppError::not_found("file not found"));
    }
    let photos = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE path = ? OR thumbnail_path = ?",
    )
    .bind(&path)
    .bind(&path)
    .fetch_all(&state.pool)
    .await?;
    if photos.len() != 1 {
        return Err(AppError::not_found("file not found"));
    }
    let photo = photos
        .into_iter()
        .next()
        .ok_or_else(|| AppError::not_found("file not found"))?;
    ensure_photo_album_access(&state, &photo, user.as_ref(), &headers).await?;
    let mime = if photo.thumbnail_path.as_deref() == Some(path.as_str()) {
        "image/png".to_string()
    } else {
        photo.mime.clone()
    };
    if !matches!(
        mime.as_str(),
        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
    ) {
        return Err(AppError::not_found("file not found"));
    }
    let bytes = state.storage.read_public(&path).await?;
    Ok(([(header::CONTENT_TYPE, mime)], Bytes::from(bytes)).into_response())
}

async fn public_photo_thumbnail(
    State(state): State<AppState>,
    OptionalAuthUser(user): OptionalAuthUser,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    ensure_photo_album_access(&state, &photo, user.as_ref(), &headers).await?;
    let (path, mime) = match &photo.thumbnail_path {
        Some(path) => (path.as_str(), "image/png".to_string()),
        None => (photo.path.as_str(), photo.mime),
    };
    let bytes = state.storage.read_public(path).await?;
    Ok(([(header::CONTENT_TYPE, mime)], Bytes::from(bytes)).into_response())
}

async fn list_photo_tags(
    State(state): State<AppState>,
    OptionalAuthUser(user): OptionalAuthUser,
    AxumPath(photo_id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&photo_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    ensure_photo_album_access(&state, &photo, user.as_ref(), &headers).await?;
    let tags = sqlx::query_as::<_, Tag>(
        "SELECT t.id, t.name, t.created_at
         FROM tags t
         INNER JOIN taggables tg ON tg.tag_id = t.id
         WHERE tg.photo_id = ? ORDER BY t.name ASC",
    )
    .bind(&photo_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": tags })))
}

async fn add_photo_tag(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(photo_id): AxumPath<String>,
    Json(request): Json<TagRequest>,
) -> Result<Json<Tag>, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&photo_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    if photo.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let name = request.name.trim();
    if name.is_empty() {
        return Err(AppError::bad_request("tag name is required"));
    }
    let existing = sqlx::query_as::<_, Tag>("SELECT id, name, created_at FROM tags WHERE name = ?")
        .bind(name)
        .fetch_optional(&state.pool)
        .await?;
    let tag = if let Some(tag) = existing {
        tag
    } else {
        let tag = Tag {
            id: Uuid::new_v4().to_string(),
            name: name.to_string(),
            created_at: now(),
        };
        sqlx::query("INSERT INTO tags (id, name, created_at) VALUES (?, ?, ?)")
            .bind(&tag.id)
            .bind(&tag.name)
            .bind(&tag.created_at)
            .execute(&state.pool)
            .await?;
        tag
    };
    let insert_sql = if is_mysql(&state) {
        "INSERT IGNORE INTO taggables (tag_id, photo_id, created_at) VALUES (?, ?, ?)"
    } else {
        "INSERT OR IGNORE INTO taggables (tag_id, photo_id, created_at) VALUES (?, ?, ?)"
    };
    sqlx::query(insert_sql)
        .bind(&tag.id)
        .bind(&photo_id)
        .bind(now())
        .execute(&state.pool)
        .await?;
    Ok(Json(tag))
}

async fn remove_photo_tag(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath((photo_id, tag_id)): AxumPath<(String, String)>,
) -> Result<Json<Value>, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&photo_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    if photo.user_id != user.id && !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    sqlx::query("DELETE FROM taggables WHERE tag_id = ? AND photo_id = ?")
        .bind(&tag_id)
        .bind(&photo_id)
        .execute(&state.pool)
        .await?;
    Ok(Json(
        json!({ "removed": true, "photo_id": photo_id, "tag_id": tag_id }),
    ))
}

async fn list_tags(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let tags = sqlx::query_as::<_, Tag>("SELECT id, name, created_at FROM tags ORDER BY name ASC")
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(json!({ "data": tags })))
}

async fn admin_tags(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let tags =
        sqlx::query_as::<_, Tag>("SELECT id, name, created_at FROM tags ORDER BY created_at DESC")
            .fetch_all(&state.pool)
            .await?;
    Ok(Json(json!({ "data": tags })))
}

async fn delete_tag(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    sqlx::query("DELETE FROM taggables WHERE tag_id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    let result = sqlx::query("DELETE FROM tags WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("tag not found"));
    }
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn photo_liked(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(photo_id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let count = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM likes WHERE photo_id = ? AND user_id = ?",
    )
    .bind(&photo_id)
    .bind(&user.id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(json!({ "photo_id": photo_id, "liked": count > 0 })))
}

async fn create_report(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<ReportRequest>,
) -> Result<Json<Report>, AppError> {
    let exists = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM photos WHERE id = ?")
        .bind(&request.photo_id)
        .fetch_one(&state.pool)
        .await?;
    if exists == 0 {
        return Err(AppError::not_found("photo not found"));
    }
    let report = Report {
        id: Uuid::new_v4().to_string(),
        user_id: user.id,
        photo_id: request.photo_id,
        reason: request.reason,
        status: "open".to_string(),
        created_at: now(),
    };
    sqlx::query(
        "INSERT INTO reports (id, user_id, photo_id, reason, status, created_at)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&report.id)
    .bind(&report.user_id)
    .bind(&report.photo_id)
    .bind(&report.reason)
    .bind(&report.status)
    .bind(&report.created_at)
    .execute(&state.pool)
    .await?;
    Ok(Json(report))
}

async fn list_notifications(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    let notifications = sqlx::query_as::<_, Notification>(
        "SELECT id, user_id, title, body, read_at, created_at
         FROM notifications WHERE user_id = ? ORDER BY created_at DESC",
    )
    .bind(&user.id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": notifications })))
}

async fn get_notification(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Notification>, AppError> {
    let notification = sqlx::query_as::<_, Notification>(
        "SELECT id, user_id, title, body, read_at, created_at
         FROM notifications WHERE id = ? AND user_id = ?",
    )
    .bind(&id)
    .bind(&user.id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("notification not found"))?;
    Ok(Json(notification))
}

async fn read_notification(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Notification>, AppError> {
    let notification = sqlx::query_as::<_, Notification>(
        "SELECT id, user_id, title, body, read_at, created_at
         FROM notifications WHERE id = ? AND user_id = ?",
    )
    .bind(&id)
    .bind(&user.id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("notification not found"))?;
    sqlx::query("UPDATE notifications SET read_at = ? WHERE id = ?")
        .bind(now())
        .bind(&id)
        .execute(&state.pool)
        .await?;
    let updated = sqlx::query_as::<_, Notification>(
        "SELECT id, user_id, title, body, read_at, created_at
         FROM notifications WHERE id = ?",
    )
    .bind(&notification.id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(updated))
}

async fn delete_own_notification(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    let result = sqlx::query("DELETE FROM notifications WHERE id = ? AND user_id = ?")
        .bind(&id)
        .bind(&user.id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("notification not found"));
    }
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn read_all_notifications(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    let result = sqlx::query(
        "UPDATE notifications SET read_at = ?
         WHERE user_id = ? AND read_at IS NULL",
    )
    .bind(now())
    .bind(&user.id)
    .execute(&state.pool)
    .await?;
    Ok(Json(json!({ "updated": result.rows_affected() })))
}

async fn unread_notification_count(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    let count = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM notifications
         WHERE user_id = ? AND read_at IS NULL",
    )
    .bind(&user.id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(json!({ "count": count })))
}

async fn create_notification(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<NotificationRequest>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let user_ids = if let Some(user_id) = request.user_id {
        vec![user_id]
    } else {
        sqlx::query_scalar::<_, String>("SELECT id FROM users")
            .fetch_all(&state.pool)
            .await?
    };
    let mut created = 0;
    for user_id in user_ids {
        sqlx::query(
            "INSERT INTO notifications (id, user_id, title, body, read_at, created_at)
             VALUES (?, ?, ?, ?, NULL, ?)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(&user_id)
        .bind(&request.title)
        .bind(&request.body)
        .bind(now())
        .execute(&state.pool)
        .await?;
        created += 1;
    }
    Ok(Json(json!({ "created": created })))
}

async fn admin_notifications(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let notifications = sqlx::query_as::<_, Notification>(
        "SELECT id, user_id, title, body, read_at, created_at
         FROM notifications ORDER BY created_at DESC LIMIT 200",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": notifications })))
}

async fn delete_notification(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let result = sqlx::query("DELETE FROM notifications WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("notification not found"));
    }
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn upgrade_status(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "current_version": state.config.version,
        "latest_version": state.config.version,
        "update_available": false,
        "license_mode": state.config.license_mode
    }))
}

async fn create_upgrade_probe(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let job_id = create_job(
        &state,
        &user.id,
        "upgrade_probe",
        &json!({ "current_version": state.config.version }),
    )
    .await?;
    Ok(Json(json!({ "job_id": job_id, "status": "queued" })))
}

async fn create_upgrade_download(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let job_id = create_job(
        &state,
        &user.id,
        "upgrade_download",
        &json!({ "version": state.config.version }),
    )
    .await?;
    Ok(Json(json!({ "job_id": job_id, "status": "queued" })))
}

async fn upgrade_manifest(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let relative_path = sqlx::query_scalar::<_, String>(
        "SELECT object_path FROM upgrade_current WHERE id = 'current'",
    )
    .fetch_optional(&state.pool)
    .await?
    .unwrap_or_else(|| "upgrades/current.json".to_string());
    let bytes = state
        .storage
        .read(&relative_path)
        .await
        .map_err(|_| AppError::not_found("upgrade manifest not found"))?;
    let manifest: Value =
        serde_json::from_slice(&bytes).map_err(|error| AppError::internal(error.to_string()))?;
    Ok(Json(manifest))
}

async fn create_notice(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<ContentRequest>,
) -> Result<Json<Notice>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let notice = Notice {
        id: Uuid::new_v4().to_string(),
        title: request.title,
        content: request.content,
        enabled: 1,
        created_at: now(),
    };
    sqlx::query(
        "INSERT INTO notices (id, title, content, enabled, created_at)
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(&notice.id)
    .bind(&notice.title)
    .bind(&notice.content)
    .bind(notice.enabled)
    .bind(&notice.created_at)
    .execute(&state.pool)
    .await?;
    Ok(Json(notice))
}

async fn admin_notices(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let notices = sqlx::query_as::<_, Notice>(
        "SELECT id, title, content, enabled, created_at
         FROM notices ORDER BY created_at DESC",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": notices })))
}

async fn delete_notice(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let result = sqlx::query("DELETE FROM notices WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("notice not found"));
    }
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn create_page(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<PageRequest>,
) -> Result<Json<Page>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let page = Page {
        id: Uuid::new_v4().to_string(),
        slug: request.slug,
        title: request.title,
        content: request.content,
        enabled: 1,
        created_at: now(),
    };
    sqlx::query(
        "INSERT INTO pages (id, slug, title, content, enabled, created_at)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&page.id)
    .bind(&page.slug)
    .bind(&page.title)
    .bind(&page.content)
    .bind(page.enabled)
    .bind(&page.created_at)
    .execute(&state.pool)
    .await?;
    Ok(Json(page))
}

async fn admin_pages(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let pages = sqlx::query_as::<_, Page>(
        "SELECT id, slug, title, content, enabled, created_at
         FROM pages ORDER BY created_at DESC",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": pages })))
}

async fn delete_page(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let result = sqlx::query("DELETE FROM pages WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("page not found"));
    }
    Ok(Json(json!({ "deleted": true, "id": id })))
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

async fn admin_stats(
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
    let orders = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM orders")
        .fetch_one(&state.pool)
        .await?;
    let revenue_cents = sqlx::query_scalar::<_, i64>(
        "SELECT COALESCE(SUM(amount_cents), 0) FROM orders WHERE status = 'paid'",
    )
    .fetch_one(&state.pool)
    .await?;
    let queued_jobs =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM jobs WHERE status = 'queued'")
            .fetch_one(&state.pool)
            .await?;
    let failed_jobs =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM jobs WHERE status = 'failed'")
            .fetch_one(&state.pool)
            .await?;
    Ok(Json(json!({
        "users": users,
        "photos": photos,
        "albums": albums,
        "shares": shares,
        "orders": orders,
        "revenue_cents": revenue_cents,
        "queued_jobs": queued_jobs,
        "failed_jobs": failed_jobs
    })))
}

async fn admin_users(
    State(state): State<AppState>,
    user: AuthUser,
    Query(query): Query<ExploreQuery>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(50).clamp(1, 100);
    let offset = (page - 1) * per_page;
    let mut builder = QueryBuilder::<sqlx::Any>::new(
        "SELECT id, email, name, role, created_at FROM users WHERE 1 = 1",
    );
    if let Some(search) = query.search.filter(|value| !value.trim().is_empty()) {
        builder.push(" AND (name LIKE ");
        builder.push_bind(format!("%{}%", search.trim()));
        builder.push(" OR email LIKE ");
        builder.push_bind(format!("%{}%", search.trim()));
        builder.push(")");
    }
    builder.push(" ORDER BY created_at DESC LIMIT ");
    builder.push_bind(per_page);
    builder.push(" OFFSET ");
    builder.push_bind(offset);
    let users = builder
        .build_query_as::<User>()
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(json!({
        "data": users,
        "meta": { "page": page, "per_page": per_page }
    })))
}

async fn admin_user(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let target = fetch_user(&state.pool, &id).await?;
    let groups = sqlx::query_as::<_, Group>(
        "SELECT g.id, g.name, g.permissions, g.created_at
         FROM `groups` g
         INNER JOIN user_groups ug ON ug.group_id = g.id
         WHERE ug.user_id = ? ORDER BY g.created_at DESC",
    )
    .bind(&id)
    .fetch_all(&state.pool)
    .await?;
    let capacity = sqlx::query_as::<_, UserCapacity>(
        "SELECT user_id, capacity_bytes, used_bytes, expires_at, updated_at
         FROM user_capacities WHERE user_id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?;
    Ok(Json(json!({
        "user": target,
        "groups": groups,
        "capacity": capacity
    })))
}

async fn admin_user_groups(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let groups = sqlx::query_as::<_, Group>(
        "SELECT g.id, g.name, g.permissions, g.created_at
         FROM `groups` g
         INNER JOIN user_groups ug ON ug.group_id = g.id
         WHERE ug.user_id = ? ORDER BY g.created_at DESC",
    )
    .bind(&id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": groups })))
}

async fn admin_user_capacity(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let capacity = sqlx::query_as::<_, UserCapacity>(
        "SELECT user_id, capacity_bytes, used_bytes, expires_at, updated_at
         FROM user_capacities WHERE user_id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?;
    Ok(Json(json!({ "data": capacity })))
}

async fn delete_user(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    if user.id == id {
        return Err(AppError::bad_request("cannot delete current user"));
    }
    let target = fetch_user(&state.pool, &id).await?;
    let mysql = is_mysql(&state);
    let lock = if mysql { " FOR UPDATE" } else { "" };
    let photo_sql = format!(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE user_id = ?{lock}"
    );
    let trash_photo_sql = format!(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photo_trash WHERE user_id = ?{lock}"
    );
    let export_sql = format!(
        "SELECT id, user_id, format, status, file_path, error, created_at, updated_at
         FROM photo_exports WHERE user_id = ?{lock}"
    );
    let intent_sql = format!(
        "SELECT original_path, thumbnail_path FROM upload_intents
         WHERE user_id = ?{lock}"
    );
    let mut transaction = crate::db::begin_write(&state.pool).await?;
    let photos = sqlx::query_as::<_, Photo>(&photo_sql)
        .bind(&id)
        .fetch_all(&mut *transaction)
        .await?;
    let trash_photos = sqlx::query_as::<_, Photo>(&trash_photo_sql)
        .bind(&id)
        .fetch_all(&mut *transaction)
        .await?;
    let exports = sqlx::query_as::<_, PhotoExport>(&export_sql)
        .bind(&id)
        .fetch_all(&mut *transaction)
        .await?;
    let intents = sqlx::query_as::<_, (String, Option<String>)>(&intent_sql)
        .bind(&id)
        .fetch_all(&mut *transaction)
        .await?;
    let cleanup_job = format!("user-delete:{id}");
    for photo in photos.iter().chain(trash_photos.iter()) {
        crate::worker::track_object_cleanup(
            &mut transaction,
            mysql,
            &cleanup_job,
            0,
            None,
            &photo.path,
        )
        .await?;
        if let Some(path) = photo.thumbnail_path.as_deref() {
            crate::worker::track_object_cleanup(
                &mut transaction,
                mysql,
                &cleanup_job,
                0,
                None,
                path,
            )
            .await?;
        }
    }
    for export in &exports {
        if let Some(path) = export.file_path.as_deref() {
            crate::worker::track_object_cleanup(
                &mut transaction,
                mysql,
                &cleanup_job,
                0,
                None,
                path,
            )
            .await?;
        }
    }
    for (original, thumbnail) in &intents {
        crate::worker::track_object_cleanup(
            &mut transaction,
            mysql,
            &cleanup_job,
            0,
            None,
            original,
        )
        .await?;
        if let Some(path) = thumbnail.as_deref() {
            crate::worker::track_object_cleanup(
                &mut transaction,
                mysql,
                &cleanup_job,
                0,
                None,
                path,
            )
            .await?;
        }
    }
    for statement in [
        "DELETE FROM payment_completions WHERE order_id IN (SELECT id FROM orders WHERE user_id = ?)",
        "DELETE FROM order_payments WHERE order_id IN (SELECT id FROM orders WHERE user_id = ?)",
        "DELETE FROM coupon_redemptions WHERE user_id = ?",
        "DELETE FROM likes WHERE user_id = ?",
        "DELETE FROM reports WHERE user_id = ?",
        "DELETE FROM feedbacks WHERE user_id = ?",
        "DELETE FROM ticket_replies WHERE user_id = ?",
        "DELETE FROM tickets WHERE user_id = ?",
        "DELETE FROM notifications WHERE user_id = ?",
        "DELETE FROM ai_tasks WHERE user_id = ?",
        "DELETE FROM scan_tasks WHERE user_id = ?",
        "DELETE FROM photo_trash_shares WHERE photo_id IN (SELECT id FROM photo_trash WHERE user_id = ?)",
        "DELETE FROM photo_trash WHERE user_id = ?",
        "DELETE FROM upload_intents WHERE user_id = ?",
        "DELETE FROM photo_exports WHERE user_id = ?",
        "DELETE FROM orders WHERE user_id = ?",
        "DELETE FROM shares WHERE photo_id IN (SELECT id FROM photos WHERE user_id = ?)",
        "DELETE FROM photos WHERE user_id = ?",
        "DELETE FROM albums WHERE user_id = ?",
        "DELETE FROM tokens WHERE user_id = ?",
        "DELETE FROM user_groups WHERE user_id = ?",
        "DELETE FROM user_capacities WHERE user_id = ?",
        "DELETE FROM users WHERE id = ?",
    ] {
        sqlx::query(statement)
            .bind(&id)
            .execute(&mut *transaction)
            .await?;
    }
    transaction.commit().await?;
    if let Err(error) = crate::worker::process_object_cleanup(&state.pool, &state.storage).await {
        tracing::warn!(%error, user_id = %id, "user assets remain queued for durable cleanup");
    }
    Ok(Json(json!({
        "deleted": true,
        "id": target.id,
        "photos": photos.len()
    })))
}

async fn update_user_role(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<RoleRequest>,
) -> Result<Json<User>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    if request.role != "admin" && request.role != "user" {
        return Err(AppError::bad_request("role must be admin or user"));
    }
    let result = sqlx::query("UPDATE users SET role = ? WHERE id = ?")
        .bind(&request.role)
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("user not found"));
    }
    Ok(Json(fetch_user(&state.pool, &id).await?))
}

async fn admin_groups(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let groups = sqlx::query_as::<_, Group>(
        "SELECT id, name, permissions, created_at
         FROM `groups` ORDER BY created_at DESC",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": groups })))
}

async fn get_group(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Group>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let group = sqlx::query_as::<_, Group>(
        "SELECT id, name, permissions, created_at FROM `groups` WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("group not found"))?;
    Ok(Json(group))
}

async fn group_users(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let users = sqlx::query_as::<_, User>(
        "SELECT u.id, u.email, u.name, u.role, u.created_at
         FROM users u
         INNER JOIN user_groups ug ON ug.user_id = u.id
         WHERE ug.group_id = ? ORDER BY u.created_at DESC",
    )
    .bind(&id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": users })))
}

async fn create_group(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<GroupRequest>,
) -> Result<Json<Group>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let group = Group {
        id: Uuid::new_v4().to_string(),
        name: request.name,
        permissions: request.permissions.to_string(),
        created_at: now(),
    };
    sqlx::query(
        "INSERT INTO `groups` (id, name, permissions, created_at)
         VALUES (?, ?, ?, ?)",
    )
    .bind(&group.id)
    .bind(&group.name)
    .bind(&group.permissions)
    .bind(&group.created_at)
    .execute(&state.pool)
    .await?;
    Ok(Json(group))
}

async fn update_group(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<GroupRequest>,
) -> Result<Json<Group>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let result = sqlx::query("UPDATE `groups` SET name = ?, permissions = ? WHERE id = ?")
        .bind(&request.name)
        .bind(request.permissions.to_string())
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("group not found"));
    }
    let group = sqlx::query_as::<_, Group>(
        "SELECT id, name, permissions, created_at FROM `groups` WHERE id = ?",
    )
    .bind(&id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(group))
}

async fn delete_group(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    sqlx::query("DELETE FROM user_groups WHERE group_id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    let result = sqlx::query("DELETE FROM `groups` WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("group not found"));
    }
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn assign_group(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(user_id): AxumPath<String>,
    Json(request): Json<AssignGroupRequest>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let user_exists = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM users WHERE id = ?")
        .bind(&user_id)
        .fetch_one(&state.pool)
        .await?;
    let group_exists = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM `groups` WHERE id = ?")
        .bind(&request.group_id)
        .fetch_one(&state.pool)
        .await?;
    if user_exists == 0 || group_exists == 0 {
        return Err(AppError::not_found("user or group not found"));
    }
    let insert_sql = if is_mysql(&state) {
        "INSERT IGNORE INTO user_groups (user_id, group_id, created_at) VALUES (?, ?, ?)"
    } else {
        "INSERT OR IGNORE INTO user_groups (user_id, group_id, created_at) VALUES (?, ?, ?)"
    };
    sqlx::query(insert_sql)
        .bind(&user_id)
        .bind(&request.group_id)
        .bind(now())
        .execute(&state.pool)
        .await?;
    Ok(Json(
        json!({ "ok": true, "user_id": user_id, "group_id": request.group_id }),
    ))
}

async fn remove_user_group(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath((user_id, group_id)): AxumPath<(String, String)>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let result = sqlx::query("DELETE FROM user_groups WHERE user_id = ? AND group_id = ?")
        .bind(&user_id)
        .bind(&group_id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("user group not found"));
    }
    Ok(Json(json!({
        "removed": true,
        "user_id": user_id,
        "group_id": group_id
    })))
}

async fn set_capacity(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(user_id): AxumPath<String>,
    Json(request): Json<CapacityRequest>,
) -> Result<Json<UserCapacity>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    if request.capacity_bytes < 0 {
        return Err(AppError::bad_request("capacity_bytes must be non-negative"));
    }
    let exists = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM users WHERE id = ?")
        .bind(&user_id)
        .fetch_one(&state.pool)
        .await?;
    if exists == 0 {
        return Err(AppError::not_found("user not found"));
    }
    let capacity_sql = if is_mysql(&state) {
        "INSERT INTO user_capacities (user_id, capacity_bytes, used_bytes, updated_at)
         VALUES (?, ?, (SELECT COALESCE(SUM(size), 0) FROM photos WHERE user_id = ?)
           + (SELECT COALESCE(SUM(size), 0) FROM photo_trash WHERE user_id = ?)
           + (SELECT COALESCE(SUM(size), 0) FROM upload_intents WHERE user_id = ?), ?)
         ON DUPLICATE KEY UPDATE
           capacity_bytes = VALUES(capacity_bytes),
           updated_at = VALUES(updated_at)"
    } else {
        "INSERT INTO user_capacities (user_id, capacity_bytes, used_bytes, updated_at)
         VALUES (?, ?, (SELECT COALESCE(SUM(size), 0) FROM photos WHERE user_id = ?)
           + (SELECT COALESCE(SUM(size), 0) FROM photo_trash WHERE user_id = ?)
           + (SELECT COALESCE(SUM(size), 0) FROM upload_intents WHERE user_id = ?), ?)
         ON CONFLICT(user_id) DO UPDATE SET
           capacity_bytes = excluded.capacity_bytes,
           updated_at = excluded.updated_at"
    };
    sqlx::query(capacity_sql)
        .bind(&user_id)
        .bind(request.capacity_bytes)
        .bind(&user_id)
        .bind(&user_id)
        .bind(&user_id)
        .bind(now())
        .execute(&state.pool)
        .await?;
    let capacity = sqlx::query_as::<_, UserCapacity>(
        "SELECT user_id, capacity_bytes, used_bytes, expires_at, updated_at
         FROM user_capacities WHERE user_id = ?",
    )
    .bind(&user_id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(capacity))
}

async fn admin_capacities(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let capacities = sqlx::query_as::<_, UserCapacity>(
        "SELECT user_id, capacity_bytes, used_bytes, expires_at, updated_at
         FROM user_capacities ORDER BY updated_at DESC",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": capacities })))
}

async fn admin_oauth_providers(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let providers = sqlx::query_as::<_, OAuthProvider>(
        "SELECT id, name, driver, config, enabled, created_at
         FROM oauth_providers ORDER BY created_at DESC",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": providers })))
}

async fn get_oauth_provider(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<OAuthProvider>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let provider = sqlx::query_as::<_, OAuthProvider>(
        "SELECT id, name, driver, config, enabled, created_at
         FROM oauth_providers WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("OAuth provider not found"))?;
    Ok(Json(provider))
}

async fn create_oauth_provider(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<DriverRequest>,
) -> Result<Json<OAuthProvider>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let provider = OAuthProvider {
        id: Uuid::new_v4().to_string(),
        name: request.name,
        driver: request.driver,
        config: request.config.to_string(),
        enabled: 1,
        created_at: now(),
    };
    sqlx::query(
        "INSERT INTO oauth_providers (id, name, driver, config, enabled, created_at)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&provider.id)
    .bind(&provider.name)
    .bind(&provider.driver)
    .bind(&provider.config)
    .bind(provider.enabled)
    .bind(&provider.created_at)
    .execute(&state.pool)
    .await?;
    Ok(Json(provider))
}

async fn update_oauth_provider(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<DriverRequest>,
) -> Result<Json<OAuthProvider>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let result =
        sqlx::query("UPDATE oauth_providers SET name = ?, driver = ?, config = ? WHERE id = ?")
            .bind(&request.name)
            .bind(&request.driver)
            .bind(request.config.to_string())
            .bind(&id)
            .execute(&state.pool)
            .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("OAuth provider not found"));
    }
    let provider = sqlx::query_as::<_, OAuthProvider>(
        "SELECT id, name, driver, config, enabled, created_at
         FROM oauth_providers WHERE id = ?",
    )
    .bind(&id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(provider))
}

async fn delete_oauth_provider(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    sqlx::query("DELETE FROM oauth_binds WHERE provider_id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    let result = sqlx::query("DELETE FROM oauth_providers WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("OAuth provider not found"));
    }
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn admin_photos(
    State(state): State<AppState>,
    user: AuthUser,
    Query(query): Query<ExploreQuery>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(50).clamp(1, 100);
    let offset = (page - 1) * per_page;
    let mut builder = QueryBuilder::<sqlx::Any>::new(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE 1 = 1",
    );
    if let Some(search) = query.search.filter(|value| !value.trim().is_empty()) {
        builder.push(" AND filename LIKE ");
        builder.push_bind(format!("%{}%", search.trim()));
    }
    builder.push(" ORDER BY created_at DESC LIMIT ");
    builder.push_bind(per_page);
    builder.push(" OFFSET ");
    builder.push_bind(offset);
    let photos = builder
        .build_query_as::<Photo>()
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(json!({
        "data": photos,
        "meta": { "page": page, "per_page": per_page }
    })))
}

async fn admin_photo_trash(
    State(state): State<AppState>,
    user: AuthUser,
    Query(query): Query<ExploreQuery>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(50).clamp(1, 100);
    let offset = (page - 1) * per_page;
    let search = query
        .search
        .filter(|value| !value.trim().is_empty())
        .map(|value| format!("%{}%", value.trim()));
    let mut count_builder =
        QueryBuilder::<sqlx::Any>::new("SELECT COUNT(*) FROM photo_trash WHERE 1 = 1");
    if let Some(search) = &search {
        count_builder.push(" AND filename LIKE ");
        count_builder.push_bind(search);
    }
    let total = count_builder
        .build_query_scalar::<i64>()
        .fetch_one(&state.pool)
        .await?;
    let mut builder = QueryBuilder::<sqlx::Any>::new(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size,
                width, height, created_at, deleted_at, deleted_by
         FROM photo_trash WHERE 1 = 1",
    );
    if let Some(search) = &search {
        builder.push(" AND filename LIKE ");
        builder.push_bind(search);
    }
    builder.push(" ORDER BY deleted_at DESC, id DESC LIMIT ");
    builder.push_bind(per_page);
    builder.push(" OFFSET ");
    builder.push_bind(offset);
    let photos = builder
        .build_query_as::<PhotoTrash>()
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(json!({
        "data": photos,
        "meta": { "page": page, "per_page": per_page, "total": total }
    })))
}

async fn restore_trashed_photo(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let mysql = is_mysql(&state);
    let lock = if mysql { " FOR UPDATE" } else { "" };
    let select_sql = format!(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size,
                width, height, created_at, deleted_at, deleted_by
         FROM photo_trash WHERE id = ?{lock}"
    );
    let mut transaction = crate::db::begin_write(&state.pool).await?;
    let photo = sqlx::query_as::<_, PhotoTrash>(&select_sql)
        .bind(&id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or_else(|| AppError::not_found("trashed photo not found"))?;
    let duplicate = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM photos WHERE id = ?")
        .bind(&photo.id)
        .fetch_one(&mut *transaction)
        .await?;
    if duplicate > 0 {
        return Err(AppError::bad_request("photo already exists"));
    }
    let album_id = match photo.album_id {
        Some(album_id) => {
            let exists = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM albums WHERE id = ?")
                .bind(&album_id)
                .fetch_one(&mut *transaction)
                .await?;
            (exists > 0).then_some(album_id)
        }
        None => None,
    };
    sqlx::query(
        "INSERT INTO photos
         (id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&photo.id)
    .bind(&photo.user_id)
    .bind(&album_id)
    .bind(&photo.filename)
    .bind(&photo.path)
    .bind(&photo.thumbnail_path)
    .bind(&photo.mime)
    .bind(photo.size)
    .bind(photo.width)
    .bind(photo.height)
    .bind(&photo.created_at)
    .execute(&mut *transaction)
    .await?;
    sqlx::query(
        "INSERT INTO shares (id, photo_id, token, expires_at, created_at)
         SELECT id, photo_id, token, expires_at, created_at
         FROM photo_trash_shares WHERE photo_id = ?",
    )
    .bind(&photo.id)
    .execute(&mut *transaction)
    .await?;
    sqlx::query("DELETE FROM photo_trash_shares WHERE photo_id = ?")
        .bind(&photo.id)
        .execute(&mut *transaction)
        .await?;
    sqlx::query("DELETE FROM photo_trash WHERE id = ?")
        .bind(&photo.id)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(Json(json!({ "restored": true, "id": photo.id })))
}

async fn purge_trashed_photo(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let mysql = is_mysql(&state);
    let select_sql = if mysql {
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size,
                width, height, created_at, deleted_at, deleted_by
         FROM photo_trash WHERE id = ? FOR UPDATE"
    } else {
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size,
                width, height, created_at, deleted_at, deleted_by
         FROM photo_trash WHERE id = ?"
    };
    let mut transaction = crate::db::begin_write(&state.pool).await?;
    let photo = sqlx::query_as::<_, PhotoTrash>(select_sql)
        .bind(&id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or_else(|| AppError::not_found("trashed photo not found"))?;
    sqlx::query("DELETE FROM photo_trash WHERE id = ?")
        .bind(&photo.id)
        .execute(&mut *transaction)
        .await?;
    sqlx::query("DELETE FROM photo_trash_shares WHERE photo_id = ?")
        .bind(&photo.id)
        .execute(&mut *transaction)
        .await?;
    release_capacity_in_transaction(&mut transaction, mysql, &photo.user_id, photo.size, &now())
        .await?;
    crate::worker::track_object_cleanup(
        &mut transaction,
        mysql,
        &format!("photo-trash-purge:{}", photo.id),
        0,
        None,
        &photo.path,
    )
    .await?;
    if let Some(path) = photo.thumbnail_path.as_deref() {
        crate::worker::track_object_cleanup(
            &mut transaction,
            mysql,
            &format!("photo-trash-purge:{}", photo.id),
            0,
            None,
            path,
        )
        .await?;
    }
    transaction.commit().await?;
    let _ = crate::worker::process_object_cleanup(&state.pool, &state.storage).await;
    Ok(Json(json!({ "deleted": true, "id": photo.id })))
}

async fn admin_albums(
    State(state): State<AppState>,
    user: AuthUser,
    Query(query): Query<ExploreQuery>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(50).clamp(1, 100);
    let offset = (page - 1) * per_page;
    let mut builder = QueryBuilder::<sqlx::Any>::new(
        "SELECT id, user_id, name, created_at FROM albums WHERE 1 = 1",
    );
    if let Some(search) = query.search.filter(|value| !value.trim().is_empty()) {
        builder.push(" AND name LIKE ");
        builder.push_bind(format!("%{}%", search.trim()));
    }
    builder.push(" ORDER BY created_at DESC LIMIT ");
    builder.push_bind(per_page);
    builder.push(" OFFSET ");
    builder.push_bind(offset);
    let albums = builder
        .build_query_as::<Album>()
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(json!({
        "data": albums,
        "meta": { "page": page, "per_page": per_page }
    })))
}

async fn admin_shares(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let shares = sqlx::query_as::<_, Share>(
        "SELECT id, photo_id, token, expires_at, created_at
         FROM shares ORDER BY created_at DESC",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": shares })))
}

async fn admin_delete_share(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let result = sqlx::query("DELETE FROM shares WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("share not found"));
    }
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn admin_orders(
    State(state): State<AppState>,
    user: AuthUser,
    Query(query): Query<OrderQuery>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(50).clamp(1, 100);
    let offset = (page - 1) * per_page;
    let mut builder = QueryBuilder::<sqlx::Any>::new(
        "SELECT id, user_id, plan_id, amount_cents, status, created_at, updated_at
         FROM orders WHERE 1 = 1",
    );
    if let Some(status) = query.status.filter(|value| !value.trim().is_empty()) {
        builder.push(" AND status = ");
        builder.push_bind(status.trim().to_string());
    }
    builder.push(" ORDER BY created_at DESC LIMIT ");
    builder.push_bind(per_page);
    builder.push(" OFFSET ");
    builder.push_bind(offset);
    let orders = builder
        .build_query_as::<Order>()
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(json!({
        "data": orders,
        "meta": { "page": page, "per_page": per_page }
    })))
}

async fn admin_order(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Order>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let order = sqlx::query_as::<_, Order>(
        "SELECT id, user_id, plan_id, amount_cents, status, created_at, updated_at
         FROM orders WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("order not found"))?;
    Ok(Json(order))
}

async fn update_order_status(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<StatusRequest>,
) -> Result<Json<Order>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let mysql = is_mysql(&state);
    let mut transaction = crate::db::begin_write(&state.pool).await?;
    let order = lock_order(&mut transaction, mysql, &id).await?;
    validate_admin_order_status(&order, &request.status)?;
    sqlx::query("UPDATE orders SET status = ?, updated_at = ? WHERE id = ?")
        .bind(&request.status)
        .bind(now())
        .bind(&id)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    let updated = sqlx::query_as::<_, Order>(
        "SELECT id, user_id, plan_id, amount_cents, status, created_at, updated_at
         FROM orders WHERE id = ?",
    )
    .bind(&id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(updated))
}

fn validate_admin_order_status(order: &Order, status: &str) -> Result<(), AppError> {
    let status = status.trim();
    if status.is_empty() {
        return Err(AppError::bad_request("order status is required"));
    }
    if status.eq_ignore_ascii_case("paid") {
        return Err(AppError::bad_request(
            "paid status requires a verified payment callback",
        ));
    }
    if order.status == "paid" || order.status == "refunded" {
        return Err(AppError::bad_request(
            "completed orders require the refund endpoint",
        ));
    }
    Ok(())
}

async fn admin_order_payments(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let payments = sqlx::query_as::<_, OrderPayment>(
        "SELECT id, order_id, provider, transaction_id, amount_cents, status, created_at
         FROM order_payments WHERE order_id = ? ORDER BY created_at DESC",
    )
    .bind(&id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": payments })))
}

async fn admin_payments(
    State(state): State<AppState>,
    user: AuthUser,
    Query(query): Query<ExploreQuery>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(50).clamp(1, 100);
    let offset = (page - 1) * per_page;
    let mut builder = QueryBuilder::<sqlx::Any>::new(
        "SELECT id, order_id, provider, transaction_id, amount_cents, status, created_at
         FROM order_payments WHERE 1 = 1",
    );
    if let Some(search) = query.search.filter(|value| !value.trim().is_empty()) {
        builder.push(" AND transaction_id LIKE ");
        builder.push_bind(format!("%{}%", search.trim()));
    }
    builder.push(" ORDER BY created_at DESC LIMIT ");
    builder.push_bind(per_page);
    builder.push(" OFFSET ");
    builder.push_bind(offset);
    let payments = builder
        .build_query_as::<OrderPayment>()
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(json!({
        "data": payments,
        "meta": { "page": page, "per_page": per_page }
    })))
}

async fn admin_ai_tasks(
    State(state): State<AppState>,
    user: AuthUser,
    Query(query): Query<JobQuery>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(50).clamp(1, 100);
    let offset = (page - 1) * per_page;
    let mut builder = QueryBuilder::<sqlx::Any>::new(
        "SELECT id, user_id, photo_id, kind, status, result, created_at, updated_at
         FROM ai_tasks WHERE 1 = 1",
    );
    if let Some(status) = query.status.filter(|value| !value.trim().is_empty()) {
        builder.push(" AND status = ");
        builder.push_bind(status.trim().to_string());
    }
    if let Some(kind) = query.kind.filter(|value| !value.trim().is_empty()) {
        builder.push(" AND kind = ");
        builder.push_bind(kind.trim().to_string());
    }
    builder.push(" ORDER BY created_at DESC LIMIT ");
    builder.push_bind(per_page);
    builder.push(" OFFSET ");
    builder.push_bind(offset);
    let tasks = builder
        .build_query_as::<AiTask>()
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(json!({
        "data": tasks,
        "meta": { "page": page, "per_page": per_page }
    })))
}

async fn admin_ai_task(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<AiTask>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let task = sqlx::query_as::<_, AiTask>(
        "SELECT id, user_id, photo_id, kind, status, result, created_at, updated_at
         FROM ai_tasks WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("AI task not found"))?;
    Ok(Json(task))
}

async fn retry_ai_task(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<AiTask>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let mut transaction = crate::db::begin_write(&state.pool).await?;
    let select_sql = if is_mysql(&state) {
        "SELECT id, user_id, photo_id, kind, status, result, created_at, updated_at
         FROM ai_tasks WHERE id = ? FOR UPDATE"
    } else {
        "SELECT id, user_id, photo_id, kind, status, result, created_at, updated_at
         FROM ai_tasks WHERE id = ?"
    };
    let task = sqlx::query_as::<_, AiTask>(select_sql)
        .bind(&id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or_else(|| AppError::not_found("AI task not found"))?;
    sqlx::query(
        "UPDATE ai_tasks
         SET status = 'queued', result = NULL, updated_at = ?
         WHERE id = ?",
    )
    .bind(now())
    .bind(&task.id)
    .execute(&mut *transaction)
    .await?;
    let job_id = requeue_logical_job(
        &mut transaction,
        &task.user_id,
        "ai_task",
        is_mysql(&state),
        "task_id",
        &json!({ "task_id": &task.id, "photo_id": &task.photo_id, "kind": &task.kind }),
    )
    .await?;
    transaction.commit().await?;
    publish_job(&state, &job_id).await;
    let updated = sqlx::query_as::<_, AiTask>(
        "SELECT id, user_id, photo_id, kind, status, result, created_at, updated_at
         FROM ai_tasks WHERE id = ?",
    )
    .bind(&task.id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(updated))
}

async fn admin_scan_tasks(
    State(state): State<AppState>,
    user: AuthUser,
    Query(query): Query<JobQuery>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(50).clamp(1, 100);
    let offset = (page - 1) * per_page;
    let mut builder = QueryBuilder::<sqlx::Any>::new(
        "SELECT id, user_id, photo_id, status, result, created_at, updated_at
         FROM scan_tasks WHERE 1 = 1",
    );
    if let Some(status) = query.status.filter(|value| !value.trim().is_empty()) {
        builder.push(" AND status = ");
        builder.push_bind(status.trim().to_string());
    }
    builder.push(" ORDER BY created_at DESC LIMIT ");
    builder.push_bind(per_page);
    builder.push(" OFFSET ");
    builder.push_bind(offset);
    let tasks = builder
        .build_query_as::<ScanTask>()
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(json!({
        "data": tasks,
        "meta": { "page": page, "per_page": per_page }
    })))
}

async fn admin_scan_task(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<ScanTask>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let task = sqlx::query_as::<_, ScanTask>(
        "SELECT id, user_id, photo_id, status, result, created_at, updated_at
         FROM scan_tasks WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("scan task not found"))?;
    Ok(Json(task))
}

async fn retry_scan_task(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<ScanTask>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let mut transaction = crate::db::begin_write(&state.pool).await?;
    let select_sql = if is_mysql(&state) {
        "SELECT id, user_id, photo_id, status, result, created_at, updated_at
         FROM scan_tasks WHERE id = ? FOR UPDATE"
    } else {
        "SELECT id, user_id, photo_id, status, result, created_at, updated_at
         FROM scan_tasks WHERE id = ?"
    };
    let task = sqlx::query_as::<_, ScanTask>(select_sql)
        .bind(&id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or_else(|| AppError::not_found("scan task not found"))?;
    sqlx::query(
        "UPDATE scan_tasks
         SET status = 'queued', result = NULL, updated_at = ?
         WHERE id = ?",
    )
    .bind(now())
    .bind(&task.id)
    .execute(&mut *transaction)
    .await?;
    let job_id = requeue_logical_job(
        &mut transaction,
        &task.user_id,
        "scan_photo",
        is_mysql(&state),
        "task_id",
        &json!({ "task_id": &task.id, "photo_id": &task.photo_id }),
    )
    .await?;
    transaction.commit().await?;
    publish_job(&state, &job_id).await;
    let updated = sqlx::query_as::<_, ScanTask>(
        "SELECT id, user_id, photo_id, status, result, created_at, updated_at
         FROM scan_tasks WHERE id = ?",
    )
    .bind(&task.id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(updated))
}

async fn admin_exports(
    State(state): State<AppState>,
    user: AuthUser,
    Query(query): Query<JobQuery>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(50).clamp(1, 100);
    let offset = (page - 1) * per_page;
    let mut builder = QueryBuilder::<sqlx::Any>::new(
        "SELECT id, user_id, format, status, file_path, error, created_at, updated_at
         FROM photo_exports WHERE 1 = 1",
    );
    if let Some(status) = query.status.filter(|value| !value.trim().is_empty()) {
        builder.push(" AND status = ");
        builder.push_bind(status.trim().to_string());
    }
    builder.push(" ORDER BY created_at DESC LIMIT ");
    builder.push_bind(per_page);
    builder.push(" OFFSET ");
    builder.push_bind(offset);
    let exports = builder
        .build_query_as::<PhotoExport>()
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(json!({
        "data": exports,
        "meta": { "page": page, "per_page": per_page }
    })))
}

async fn admin_export(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<PhotoExport>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let export = sqlx::query_as::<_, PhotoExport>(
        "SELECT id, user_id, format, status, file_path, error, created_at, updated_at
         FROM photo_exports WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("export not found"))?;
    Ok(Json(export))
}

async fn retry_export(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<PhotoExport>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let mut transaction = crate::db::begin_write(&state.pool).await?;
    let select_sql = if is_mysql(&state) {
        "SELECT id, user_id, format, status, file_path, error, created_at, updated_at
         FROM photo_exports WHERE id = ? FOR UPDATE"
    } else {
        "SELECT id, user_id, format, status, file_path, error, created_at, updated_at
         FROM photo_exports WHERE id = ?"
    };
    let export = sqlx::query_as::<_, PhotoExport>(select_sql)
        .bind(&id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or_else(|| AppError::not_found("export not found"))?;
    sqlx::query(
        "UPDATE photo_exports
         SET status = 'queued', file_path = NULL, error = NULL, updated_at = ?
         WHERE id = ?",
    )
    .bind(now())
    .bind(&export.id)
    .execute(&mut *transaction)
    .await?;
    if let Some(file_path) = &export.file_path {
        crate::worker::track_object_cleanup(
            &mut transaction,
            is_mysql(&state),
            &format!("export-retry:{}", export.id),
            0,
            None,
            file_path,
        )
        .await?;
    }
    let job_id = requeue_logical_job(
        &mut transaction,
        &export.user_id,
        "photo_export",
        is_mysql(&state),
        "export_id",
        &json!({ "export_id": &export.id, "format": &export.format }),
    )
    .await?;
    transaction.commit().await?;
    publish_job(&state, &job_id).await;
    let updated = sqlx::query_as::<_, PhotoExport>(
        "SELECT id, user_id, format, status, file_path, error, created_at, updated_at
         FROM photo_exports WHERE id = ?",
    )
    .bind(&export.id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(updated))
}

async fn delete_export(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let mut transaction = crate::db::begin_write(&state.pool).await?;
    let select_sql = if is_mysql(&state) {
        "SELECT id, user_id, format, status, file_path, error, created_at, updated_at
         FROM photo_exports WHERE id = ? FOR UPDATE"
    } else {
        "SELECT id, user_id, format, status, file_path, error, created_at, updated_at
         FROM photo_exports WHERE id = ?"
    };
    let export = sqlx::query_as::<_, PhotoExport>(select_sql)
        .bind(&id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or_else(|| AppError::not_found("export not found"))?;
    sqlx::query("DELETE FROM photo_exports WHERE id = ?")
        .bind(&export.id)
        .execute(&mut *transaction)
        .await?;
    if let Some(file_path) = &export.file_path {
        crate::worker::track_object_cleanup(
            &mut transaction,
            is_mysql(&state),
            &format!("export-delete:{}", export.id),
            0,
            None,
            file_path,
        )
        .await?;
    }
    transaction.commit().await?;
    Ok(Json(json!({ "deleted": true, "id": export.id })))
}

async fn admin_tickets(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let tickets = sqlx::query_as::<_, Ticket>(
        "SELECT id, user_id, subject, status, created_at, updated_at
         FROM tickets ORDER BY created_at DESC",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": tickets })))
}

async fn admin_feedback(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let feedback = sqlx::query_as::<_, Feedback>(
        "SELECT id, user_id, content, status, created_at
         FROM feedbacks ORDER BY created_at DESC",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": feedback })))
}

async fn admin_reports(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let reports = sqlx::query_as::<_, Report>(
        "SELECT id, user_id, photo_id, reason, status, created_at
         FROM reports ORDER BY created_at DESC",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": reports })))
}

async fn update_ticket_status(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<StatusRequest>,
) -> Result<Json<Ticket>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let result = sqlx::query("UPDATE tickets SET status = ?, updated_at = ? WHERE id = ?")
        .bind(&request.status)
        .bind(now())
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("ticket not found"));
    }
    let ticket = sqlx::query_as::<_, Ticket>(
        "SELECT id, user_id, subject, status, created_at, updated_at
         FROM tickets WHERE id = ?",
    )
    .bind(&id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(ticket))
}

async fn delete_ticket(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    sqlx::query("DELETE FROM ticket_replies WHERE ticket_id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    let result = sqlx::query("DELETE FROM tickets WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("ticket not found"));
    }
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn update_feedback_status(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<StatusRequest>,
) -> Result<Json<Feedback>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let result = sqlx::query("UPDATE feedbacks SET status = ? WHERE id = ?")
        .bind(&request.status)
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("feedback not found"));
    }
    let feedback = sqlx::query_as::<_, Feedback>(
        "SELECT id, user_id, content, status, created_at
         FROM feedbacks WHERE id = ?",
    )
    .bind(&id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(feedback))
}

async fn delete_feedback(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let result = sqlx::query("DELETE FROM feedbacks WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("feedback not found"));
    }
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn update_report_status(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<StatusRequest>,
) -> Result<Json<Report>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let result = sqlx::query("UPDATE reports SET status = ? WHERE id = ?")
        .bind(&request.status)
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("report not found"));
    }
    let report = sqlx::query_as::<_, Report>(
        "SELECT id, user_id, photo_id, reason, status, created_at
         FROM reports WHERE id = ?",
    )
    .bind(&id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(report))
}

async fn delete_report(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let result = sqlx::query("DELETE FROM reports WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("report not found"));
    }
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn admin_jobs(
    State(state): State<AppState>,
    user: AuthUser,
    Query(query): Query<JobQuery>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(50).clamp(1, 100);
    let offset = (page - 1) * per_page;
    let mut builder = QueryBuilder::<sqlx::Any>::new(
        "SELECT id, user_id, kind, status, payload, created_at, updated_at
         FROM jobs WHERE 1 = 1",
    );
    if let Some(status) = query.status.filter(|value| !value.trim().is_empty()) {
        builder.push(" AND status = ");
        builder.push_bind(status.trim().to_string());
    }
    if let Some(kind) = query.kind.filter(|value| !value.trim().is_empty()) {
        builder.push(" AND kind = ");
        builder.push_bind(kind.trim().to_string());
    }
    builder.push(" ORDER BY created_at DESC LIMIT ");
    builder.push_bind(per_page);
    builder.push(" OFFSET ");
    builder.push_bind(offset);
    let jobs = builder
        .build_query_as::<Job>()
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(json!({
        "data": jobs,
        "meta": { "page": page, "per_page": per_page }
    })))
}

async fn admin_job(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Job>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let job = sqlx::query_as::<_, Job>(
        "SELECT id, user_id, kind, status, payload, created_at, updated_at
         FROM jobs WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("job not found"))?;
    Ok(Json(job))
}

async fn retry_job(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Job>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let job = sqlx::query_as::<_, Job>(
        "SELECT id, user_id, kind, status, payload, created_at, updated_at
         FROM jobs WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("job not found"))?;
    if !crate::worker::requeue_job(&state.pool, &job.id).await? {
        return Err(AppError::not_found("job not found"));
    }
    publish_job(&state, &job.id).await;
    let updated = sqlx::query_as::<_, Job>(
        "SELECT id, user_id, kind, status, payload, created_at, updated_at
         FROM jobs WHERE id = ?",
    )
    .bind(&job.id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(updated))
}

async fn admin_storage_drivers(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let drivers = sqlx::query_as::<_, StorageDriver>(
        "SELECT id, name, driver, config, enabled, created_at
         FROM storage_drivers ORDER BY created_at DESC",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": drivers })))
}

async fn create_storage_driver(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<DriverRequest>,
) -> Result<Json<StorageDriver>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let driver = StorageDriver {
        id: Uuid::new_v4().to_string(),
        name: request.name,
        driver: request.driver,
        config: request.config.to_string(),
        enabled: 1,
        created_at: now(),
    };
    sqlx::query(
        "INSERT INTO storage_drivers (id, name, driver, config, enabled, created_at)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&driver.id)
    .bind(&driver.name)
    .bind(&driver.driver)
    .bind(&driver.config)
    .bind(driver.enabled)
    .bind(&driver.created_at)
    .execute(&state.pool)
    .await?;
    Ok(Json(driver))
}

async fn update_storage_driver(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<DriverRequest>,
) -> Result<Json<StorageDriver>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let result =
        sqlx::query("UPDATE storage_drivers SET name = ?, driver = ?, config = ? WHERE id = ?")
            .bind(&request.name)
            .bind(&request.driver)
            .bind(request.config.to_string())
            .bind(&id)
            .execute(&state.pool)
            .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("storage driver not found"));
    }
    let driver = sqlx::query_as::<_, StorageDriver>(
        "SELECT id, name, driver, config, enabled, created_at
         FROM storage_drivers WHERE id = ?",
    )
    .bind(&id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(driver))
}

async fn delete_storage_driver(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let result = sqlx::query("DELETE FROM storage_drivers WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("storage driver not found"));
    }
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn admin_ai_drivers(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let drivers = sqlx::query_as::<_, AiDriver>(
        "SELECT id, name, driver, config, enabled, created_at
         FROM ai_drivers ORDER BY created_at DESC",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": drivers })))
}

async fn create_ai_driver(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<DriverRequest>,
) -> Result<Json<AiDriver>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let driver = AiDriver {
        id: Uuid::new_v4().to_string(),
        name: request.name,
        driver: request.driver,
        config: request.config.to_string(),
        enabled: 1,
        created_at: now(),
    };
    sqlx::query(
        "INSERT INTO ai_drivers (id, name, driver, config, enabled, created_at)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&driver.id)
    .bind(&driver.name)
    .bind(&driver.driver)
    .bind(&driver.config)
    .bind(driver.enabled)
    .bind(&driver.created_at)
    .execute(&state.pool)
    .await?;
    Ok(Json(driver))
}

async fn update_ai_driver(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<DriverRequest>,
) -> Result<Json<AiDriver>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let result = sqlx::query("UPDATE ai_drivers SET name = ?, driver = ?, config = ? WHERE id = ?")
        .bind(&request.name)
        .bind(&request.driver)
        .bind(request.config.to_string())
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("AI driver not found"));
    }
    let driver = sqlx::query_as::<_, AiDriver>(
        "SELECT id, name, driver, config, enabled, created_at
         FROM ai_drivers WHERE id = ?",
    )
    .bind(&id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(driver))
}

async fn delete_ai_driver(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let result = sqlx::query("DELETE FROM ai_drivers WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("AI driver not found"));
    }
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn admin_payment_drivers(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let drivers = sqlx::query_as::<_, PaymentDriver>(
        "SELECT id, name, driver, config, enabled, created_at
         FROM payment_drivers ORDER BY created_at DESC",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": drivers })))
}

async fn create_payment_driver(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<DriverRequest>,
) -> Result<Json<PaymentDriver>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let driver = PaymentDriver {
        id: Uuid::new_v4().to_string(),
        name: request.name,
        driver: request.driver,
        config: request.config.to_string(),
        enabled: 1,
        created_at: now(),
    };
    sqlx::query(
        "INSERT INTO payment_drivers (id, name, driver, config, enabled, created_at)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&driver.id)
    .bind(&driver.name)
    .bind(&driver.driver)
    .bind(&driver.config)
    .bind(driver.enabled)
    .bind(&driver.created_at)
    .execute(&state.pool)
    .await?;
    Ok(Json(driver))
}

async fn update_payment_driver(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<DriverRequest>,
) -> Result<Json<PaymentDriver>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let result = sqlx::query(
        "UPDATE payment_drivers
         SET name = ?, driver = ?, config = ?
         WHERE id = ?",
    )
    .bind(&request.name)
    .bind(&request.driver)
    .bind(request.config.to_string())
    .bind(&id)
    .execute(&state.pool)
    .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("payment driver not found"));
    }
    let driver = sqlx::query_as::<_, PaymentDriver>(
        "SELECT id, name, driver, config, enabled, created_at
         FROM payment_drivers WHERE id = ?",
    )
    .bind(&id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(driver))
}

async fn delete_payment_driver(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let result = sqlx::query("DELETE FROM payment_drivers WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("payment driver not found"));
    }
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn admin_mail_drivers(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let drivers = sqlx::query_as::<_, MailDriver>(
        "SELECT id, name, driver, config, enabled, created_at
         FROM mail_drivers ORDER BY created_at DESC",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": drivers })))
}

async fn create_mail_driver(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<DriverRequest>,
) -> Result<Json<MailDriver>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let driver = MailDriver {
        id: Uuid::new_v4().to_string(),
        name: request.name,
        driver: request.driver,
        config: request.config.to_string(),
        enabled: 1,
        created_at: now(),
    };
    sqlx::query(
        "INSERT INTO mail_drivers (id, name, driver, config, enabled, created_at)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&driver.id)
    .bind(&driver.name)
    .bind(&driver.driver)
    .bind(&driver.config)
    .bind(driver.enabled)
    .bind(&driver.created_at)
    .execute(&state.pool)
    .await?;
    Ok(Json(driver))
}

async fn update_mail_driver(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<DriverRequest>,
) -> Result<Json<MailDriver>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let result =
        sqlx::query("UPDATE mail_drivers SET name = ?, driver = ?, config = ? WHERE id = ?")
            .bind(&request.name)
            .bind(&request.driver)
            .bind(request.config.to_string())
            .bind(&id)
            .execute(&state.pool)
            .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("mail driver not found"));
    }
    let driver = sqlx::query_as::<_, MailDriver>(
        "SELECT id, name, driver, config, enabled, created_at
         FROM mail_drivers WHERE id = ?",
    )
    .bind(&id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(driver))
}

async fn delete_mail_driver(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let result = sqlx::query("DELETE FROM mail_drivers WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("mail driver not found"));
    }
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn admin_sms_drivers(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let drivers = sqlx::query_as::<_, SmsDriver>(
        "SELECT id, name, driver, config, enabled, created_at
         FROM sms_drivers ORDER BY created_at DESC",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": drivers })))
}

async fn create_sms_driver(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<DriverRequest>,
) -> Result<Json<SmsDriver>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let driver = SmsDriver {
        id: Uuid::new_v4().to_string(),
        name: request.name,
        driver: request.driver,
        config: request.config.to_string(),
        enabled: 1,
        created_at: now(),
    };
    sqlx::query(
        "INSERT INTO sms_drivers (id, name, driver, config, enabled, created_at)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&driver.id)
    .bind(&driver.name)
    .bind(&driver.driver)
    .bind(&driver.config)
    .bind(driver.enabled)
    .bind(&driver.created_at)
    .execute(&state.pool)
    .await?;
    Ok(Json(driver))
}

async fn update_sms_driver(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<DriverRequest>,
) -> Result<Json<SmsDriver>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let result =
        sqlx::query("UPDATE sms_drivers SET name = ?, driver = ?, config = ? WHERE id = ?")
            .bind(&request.name)
            .bind(&request.driver)
            .bind(request.config.to_string())
            .bind(&id)
            .execute(&state.pool)
            .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("SMS driver not found"));
    }
    let driver = sqlx::query_as::<_, SmsDriver>(
        "SELECT id, name, driver, config, enabled, created_at
         FROM sms_drivers WHERE id = ?",
    )
    .bind(&id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(driver))
}

async fn delete_sms_driver(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let result = sqlx::query("DELETE FROM sms_drivers WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("SMS driver not found"));
    }
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn admin_scan_drivers(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let drivers = sqlx::query_as::<_, ScanDriver>(
        "SELECT id, name, driver, config, enabled, created_at
         FROM scan_drivers ORDER BY created_at DESC",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": drivers })))
}

async fn create_scan_driver(
    State(state): State<AppState>,
    user: AuthUser,
    Json(request): Json<DriverRequest>,
) -> Result<Json<ScanDriver>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let driver = ScanDriver {
        id: Uuid::new_v4().to_string(),
        name: request.name,
        driver: request.driver,
        config: request.config.to_string(),
        enabled: 1,
        created_at: now(),
    };
    sqlx::query(
        "INSERT INTO scan_drivers (id, name, driver, config, enabled, created_at)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&driver.id)
    .bind(&driver.name)
    .bind(&driver.driver)
    .bind(&driver.config)
    .bind(driver.enabled)
    .bind(&driver.created_at)
    .execute(&state.pool)
    .await?;
    Ok(Json(driver))
}

async fn update_scan_driver(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<DriverRequest>,
) -> Result<Json<ScanDriver>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let result =
        sqlx::query("UPDATE scan_drivers SET name = ?, driver = ?, config = ? WHERE id = ?")
            .bind(&request.name)
            .bind(&request.driver)
            .bind(request.config.to_string())
            .bind(&id)
            .execute(&state.pool)
            .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("scan driver not found"));
    }
    let driver = sqlx::query_as::<_, ScanDriver>(
        "SELECT id, name, driver, config, enabled, created_at
         FROM scan_drivers WHERE id = ?",
    )
    .bind(&id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(driver))
}

async fn delete_scan_driver(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let result = sqlx::query("DELETE FROM scan_drivers WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("scan driver not found"));
    }
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn admin_settings(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Value>, AppError> {
    if !user.is_admin() {
        return Err(AppError::Forbidden);
    }
    let rows = sqlx::query_as::<_, (String, String)>("SELECT `key`, value FROM settings")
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
    let mut transaction = crate::db::begin_write(&state.pool).await?;
    for (key, value) in &settings {
        let setting_sql = if is_mysql(&state) {
            "INSERT INTO settings (`key`, value, updated_at) VALUES (?, ?, ?)
             ON DUPLICATE KEY UPDATE value = VALUES(value), updated_at = VALUES(updated_at)"
        } else {
            "INSERT INTO settings (`key`, value, updated_at) VALUES (?, ?, ?)
             ON CONFLICT(`key`) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at"
        };
        sqlx::query(setting_sql)
            .bind(key)
            .bind(value)
            .bind(now())
            .execute(&mut *transaction)
            .await?;
    }
    transaction.commit().await?;
    Ok(Json(json!({ "ok": true, "data": settings })))
}

#[cfg(test)]
mod payment_signature_tests {
    use super::*;

    #[test]
    fn hmac_sha256_matches_rfc_4231_case_two() {
        let signature = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            hex::encode(signature),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn signature_header_accepts_sha256_prefix() {
        let mut headers = HeaderMap::new();
        headers.insert("x-signature", "sha256=abc".parse().unwrap());
        assert_eq!(
            payment_signature_header(&headers, &json!({})).as_deref(),
            Some("sha256=abc")
        );
    }

    #[test]
    fn non_json_accept_is_normalized_for_api_requests() {
        let mut headers = HeaderMap::new();
        headers.insert(header::ACCEPT, HeaderValue::from_static("text/html"));
        ensure_json_accept(&mut headers);
        assert_eq!(
            headers
                .get(header::ACCEPT)
                .and_then(|value| value.to_str().ok()),
            Some("application/json")
        );
    }
}

#[cfg(test)]
mod cors_tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    fn app(origins: &[String]) -> Router {
        Router::new()
            .route("/", get(|| async { "ok" }))
            .layer(cors_layer(origins))
    }

    #[tokio::test]
    async fn credentialed_preflight_echoes_allowed_origin_and_headers() {
        let origin = "http://127.0.0.1:3000";
        let request = Request::builder()
            .method(Method::OPTIONS)
            .uri("/")
            .header(header::ORIGIN, origin)
            .header("access-control-request-method", "POST")
            .header(
                "access-control-request-headers",
                "content-type,x-csrf-token,x-album-grant",
            )
            .body(Body::empty())
            .unwrap();

        let response = app(&[origin.to_string()]).oneshot(request).await.unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get("access-control-allow-origin")
                .and_then(|value| value.to_str().ok()),
            Some(origin)
        );
        assert_eq!(
            response
                .headers()
                .get("access-control-allow-credentials")
                .and_then(|value| value.to_str().ok()),
            Some("true")
        );
        let allowed_headers = response
            .headers()
            .get("access-control-allow-headers")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_ascii_lowercase();
        assert!(allowed_headers.contains("content-type"));
        assert!(allowed_headers.contains("x-csrf-token"));
        assert!(allowed_headers.contains("x-album-grant"));
    }

    #[tokio::test]
    async fn disallowed_origin_receives_no_cors_grant() {
        let request = Request::builder()
            .method(Method::GET)
            .uri("/")
            .header(header::ORIGIN, "https://not-allowed.example")
            .body(Body::empty())
            .unwrap();

        let response = app(&["http://127.0.0.1:3000".to_string()])
            .oneshot(request)
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        assert!(response
            .headers()
            .get("access-control-allow-origin")
            .is_none());
    }
}

#[cfg(test)]
mod grant_tests {
    use super::{lock_album_for_unlock, token_hash, unlock_album, validate_album_grant_at};
    use crate::auth::{hash_password, AuthUser, OptionalAuthUser};
    use crate::config::Config;
    use crate::models::AlbumPasswordRequest;
    use crate::rate_limit::RateLimiter;
    use crate::state::AppState;
    use crate::storage::Storage;
    use axum::extract::{Path as AxumPath, State};
    use axum::Json;
    use sqlx::any::{install_default_drivers, AnyPoolOptions};
    use sqlx::AnyPool;
    use std::sync::Arc;
    use std::time::Duration;

    async fn test_pool() -> AnyPool {
        install_default_drivers();
        let pool = AnyPoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        pool
    }

    async fn test_state() -> AppState {
        let pool = test_pool().await;
        let config = Config {
            bind_addr: "127.0.0.1:0".to_string(),
            database_url: "sqlite::memory:".to_string(),
            redis_url: None,
            upload_dir: std::env::temp_dir(),
            public_base_url: "http://127.0.0.1".to_string(),
            cors_origins: vec![],
            trusted_proxies: vec![],
            album_grant_ttl_seconds: 900,
            rate_limit_per_minute: 0,
            license_mode: "local".to_string(),
            version: "test".to_string(),
            brand: "test".to_string(),
        };
        let storage = Storage::from_config(&config).unwrap();
        AppState {
            pool,
            redis: None,
            config: Arc::new(config),
            rate_limiter: Arc::new(RateLimiter::per_minute(0)),
            storage,
        }
    }

    fn user() -> AuthUser {
        AuthUser {
            id: "user-1".to_string(),
            email: "user-1@example.com".to_string(),
            name: "User".to_string(),
            role: "user".to_string(),
        }
    }

    async fn insert_album(pool: &AnyPool, album_id: &str) {
        sqlx::query(
            "INSERT OR IGNORE INTO users
             (id, email, name, password_hash, role, created_at)
             VALUES ('user-1', 'user-1@example.com', 'User', 'hash', 'user',
                     '2026-01-01T00:00:00Z')",
        )
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO albums (id, user_id, name, created_at, password_hash)
             VALUES (?, 'user-1', 'Album', '2026-01-01T00:00:00Z', 'hash')",
        )
        .bind(album_id)
        .execute(pool)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn grants_enforce_expiry_album_binding_and_token_format() {
        let pool = test_pool().await;
        insert_album(&pool, "album-1").await;
        insert_album(&pool, "album-2").await;
        let token = "a".repeat(64);
        sqlx::query(
            "INSERT INTO album_grants (token_hash, album_id, expires_at, created_at)
             VALUES (?, 'album-1', '2026-01-01T00:00:00Z', '2025-12-31T23:59:00Z')",
        )
        .bind(token_hash(&token))
        .execute(&pool)
        .await
        .unwrap();

        validate_album_grant_at(&pool, "album-1", &token, "2025-12-31T23:59:59Z")
            .await
            .unwrap();
        assert!(
            validate_album_grant_at(&pool, "album-1", &token, "2026-01-01T00:00:00Z")
                .await
                .is_err()
        );
        assert!(
            validate_album_grant_at(&pool, "album-2", &token, "2025-12-31T23:59:59Z")
                .await
                .is_err()
        );
        assert!(
            validate_album_grant_at(&pool, "album-1", "malformed", "2025-12-31T23:59:59Z")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn unlocks_that_do_not_need_access_do_not_create_grants() {
        let state = test_state().await;
        insert_album(&state.pool, "public-album").await;
        sqlx::query("UPDATE albums SET password_hash = NULL WHERE id = 'public-album'")
            .execute(&state.pool)
            .await
            .unwrap();
        insert_album(&state.pool, "owned-album").await;

        for _ in 0..3 {
            let result = unlock_album(
                State(state.clone()),
                OptionalAuthUser(None),
                AxumPath("public-album".to_string()),
                Json(AlbumPasswordRequest {
                    password: String::new(),
                }),
            )
            .await;
            assert!(result.is_err());
        }
        let owner_result = unlock_album(
            State(state.clone()),
            OptionalAuthUser(Some(user())),
            AxumPath("owned-album".to_string()),
            Json(AlbumPasswordRequest {
                password: String::new(),
            }),
        )
        .await;
        assert!(owner_result.is_err());
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM album_grants")
                .fetch_one(&state.pool)
                .await
                .unwrap(),
            0
        );
    }

    #[tokio::test]
    async fn protected_unlock_still_issues_a_grant() {
        let state = test_state().await;
        insert_album(&state.pool, "protected-album").await;
        let password_hash = hash_password("album-secret").unwrap();
        sqlx::query("UPDATE albums SET password_hash = ? WHERE id = 'protected-album'")
            .bind(password_hash)
            .execute(&state.pool)
            .await
            .unwrap();

        let response = unlock_album(
            State(state.clone()),
            OptionalAuthUser(None),
            AxumPath("protected-album".to_string()),
            Json(AlbumPasswordRequest {
                password: "album-secret".to_string(),
            }),
        )
        .await
        .unwrap();
        assert!(response.0.unlocked);
        assert_eq!(response.0.grant.token.len(), 64);
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM album_grants")
                .fetch_one(&state.pool)
                .await
                .unwrap(),
            1
        );
    }

    #[tokio::test]
    async fn sqlite_unlock_waits_for_the_write_lock_before_reading() {
        install_default_drivers();
        let path = std::env::temp_dir().join(format!(
            "oneimg-album-unlock-lock-test-{}.db",
            uuid::Uuid::new_v4()
        ));
        std::fs::File::create(&path).unwrap();
        let pool = AnyPoolOptions::new()
            .max_connections(2)
            .connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        insert_album(&pool, "album-1").await;

        let mut blocker = pool.begin().await.unwrap();
        sqlx::query("UPDATE albums SET password_hash = 'new-hash' WHERE id = 'album-1'")
            .execute(&mut *blocker)
            .await
            .unwrap();
        let unlock_pool = pool.clone();
        let unlock_task = tokio::spawn(async move {
            let mut transaction = unlock_pool.begin().await.unwrap();
            let album = lock_album_for_unlock(&mut transaction, false, "album-1").await;
            transaction.rollback().await.unwrap();
            album
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!unlock_task.is_finished());
        blocker.commit().await.unwrap();
        let album = tokio::time::timeout(Duration::from_secs(2), unlock_task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(album.password_hash.as_deref(), Some("new-hash"));
        pool.close().await;
        std::fs::remove_file(path).unwrap();
    }
}

#[cfg(test)]
mod payment_tests {
    use super::{
        legacy_payment_callback_request, pay_order, process_payment_callback, update_order_status,
        verify_payment_callback_signature, PaymentCallbackRequest,
    };
    use crate::auth::AuthUser;
    use crate::config::Config;
    use crate::models::{PayRequest, StatusRequest};
    use crate::rate_limit::RateLimiter;
    use crate::state::AppState;
    use crate::storage::Storage;
    use axum::extract::{Path as AxumPath, State};
    use axum::http::HeaderMap;
    use axum::Json;
    use sqlx::any::{install_default_drivers, AnyPoolOptions};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn test_state() -> AppState {
        install_default_drivers();
        let pool = AnyPoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        let config = Config {
            bind_addr: "127.0.0.1:0".to_string(),
            database_url: "sqlite::memory:".to_string(),
            redis_url: None,
            upload_dir: std::env::temp_dir(),
            public_base_url: "http://127.0.0.1".to_string(),
            cors_origins: vec![],
            trusted_proxies: vec![],
            album_grant_ttl_seconds: 900,
            rate_limit_per_minute: 0,
            license_mode: "local".to_string(),
            version: "test".to_string(),
            brand: "test".to_string(),
        };
        let storage = Storage::from_config(&config).unwrap();
        AppState {
            pool,
            redis: None,
            config: Arc::new(config),
            rate_limiter: Arc::new(RateLimiter::per_minute(0)),
            storage,
        }
    }

    async fn insert_order(state: &AppState, order_id: &str, plan_id: &str) {
        sqlx::query(
            "INSERT INTO orders
             (id, user_id, plan_id, amount_cents, status, created_at, updated_at)
             VALUES (?, 'user-1', ?, 100, 'pending', '2026-01-01T00:00:00Z',
                     '2026-01-01T00:00:00Z')",
        )
        .bind(order_id)
        .bind(plan_id)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT OR IGNORE INTO user_capacities
             (user_id, capacity_bytes, used_bytes, expires_at, updated_at)
             VALUES ('user-1', 1000, 0, NULL, '2026-01-01T00:00:00Z')",
        )
        .execute(&state.pool)
        .await
        .unwrap();
    }

    async fn insert_plan(state: &AppState, plan_id: &str) {
        sqlx::query(
            "INSERT INTO plans
             (id, name, price_cents, capacity_bytes, duration_days, enabled, created_at)
             VALUES (?, 'plan', 100, 2000, 1, 1, '2026-01-01T00:00:00Z')",
        )
        .bind(plan_id)
        .execute(&state.pool)
        .await
        .unwrap();
    }

    fn callback(order_id: &str, transaction_id: &str) -> PaymentCallbackRequest {
        PaymentCallbackRequest {
            order_id: order_id.to_string(),
            provider: "provider".to_string(),
            transaction_id: transaction_id.to_string(),
            status: Some("succeeded".to_string()),
            amount_cents: Some(100),
        }
    }

    async fn scalar(state: &AppState, sql: &str) -> i64 {
        sqlx::query_scalar::<_, i64>(sql)
            .fetch_one(&state.pool)
            .await
            .unwrap()
    }

    fn user() -> AuthUser {
        AuthUser {
            id: "user-1".to_string(),
            email: "user@example.com".to_string(),
            name: "User".to_string(),
            role: "user".to_string(),
        }
    }

    async fn pay(
        state: &AppState,
        user: &AuthUser,
    ) -> Result<Json<serde_json::Value>, crate::error::AppError> {
        pay_order(
            State(state.clone()),
            user.clone(),
            AxumPath("order-1".to_string()),
            Json(PayRequest {
                provider: "provider".to_string(),
            }),
        )
        .await
    }

    async fn install_driver(state: &AppState, address: std::net::SocketAddr) {
        let config = serde_json::json!({
            "checkout_url": format!("http://{address}/checkout"),
            "webhook_secret": "secret"
        })
        .to_string();
        sqlx::query(
            "INSERT INTO payment_drivers (id, name, driver, config, enabled, created_at)
             VALUES ('driver-1', 'provider', 'http', ?, 1, '2026-01-01T00:00:00Z')",
        )
        .bind(config)
        .execute(&state.pool)
        .await
        .unwrap();
    }

    async fn write_response(socket: &mut tokio::net::TcpStream, status: &str, body: &str) {
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(response.as_bytes()).await.unwrap();
    }

    #[tokio::test]
    async fn successful_callback_is_atomic_and_idempotent() {
        let state = test_state().await;
        insert_plan(&state, "plan-1").await;
        insert_order(&state, "order-1", "plan-1").await;

        let first = process_payment_callback(&state, callback("order-1", "tx-1"))
            .await
            .unwrap();
        assert_eq!(first.0["order"]["status"], "paid");
        assert_eq!(first.0["idempotent"], false);
        let expires_at = sqlx::query_scalar::<_, String>(
            "SELECT expires_at FROM user_capacities WHERE user_id = 'user-1'",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();

        let second = process_payment_callback(&state, callback("order-1", "tx-1"))
            .await
            .unwrap();
        assert_eq!(second.0["idempotent"], true);
        assert_eq!(
            scalar(&state, "SELECT COUNT(*) FROM order_payments").await,
            1
        );
        assert_eq!(
            scalar(&state, "SELECT COUNT(*) FROM payment_completions").await,
            1
        );
        assert_eq!(
            scalar(
                &state,
                "SELECT COUNT(*) FROM jobs WHERE kind = 'payment_received'"
            )
            .await,
            1
        );
        let expires_after_retry = sqlx::query_scalar::<_, String>(
            "SELECT expires_at FROM user_capacities WHERE user_id = 'user-1'",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(expires_at, expires_after_retry);
    }

    #[tokio::test]
    async fn failed_payment_rolls_back_and_can_be_retried() {
        let state = test_state().await;
        insert_order(&state, "order-1", "missing-plan").await;

        let error = process_payment_callback(&state, callback("order-1", "tx-1"))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("plan not found"));
        assert_eq!(
            scalar(
                &state,
                "SELECT COUNT(*) FROM orders WHERE status = 'pending'"
            )
            .await,
            1
        );
        assert_eq!(
            scalar(&state, "SELECT COUNT(*) FROM order_payments").await,
            0
        );
        assert_eq!(
            scalar(&state, "SELECT COUNT(*) FROM payment_completions").await,
            0
        );
        assert_eq!(scalar(&state, "SELECT COUNT(*) FROM jobs").await, 0);

        insert_plan(&state, "missing-plan").await;
        let retry = process_payment_callback(&state, callback("order-1", "tx-1"))
            .await
            .unwrap();
        assert_eq!(retry.0["order"]["status"], "paid");
        assert_eq!(
            scalar(&state, "SELECT COUNT(*) FROM order_payments").await,
            1
        );
        assert_eq!(
            scalar(&state, "SELECT COUNT(*) FROM payment_completions").await,
            1
        );
    }

    #[tokio::test]
    async fn unsuccessful_or_mismatched_callbacks_do_not_mutate_orders() {
        let state = test_state().await;
        insert_plan(&state, "plan-1").await;
        insert_order(&state, "order-1", "plan-1").await;
        let mut failed = callback("order-1", "tx-failed");
        failed.status = Some("failed".to_string());
        assert!(process_payment_callback(&state, failed).await.is_err());
        let mut wrong_amount = callback("order-1", "tx-amount");
        wrong_amount.amount_cents = Some(99);
        assert!(process_payment_callback(&state, wrong_amount)
            .await
            .is_err());
        assert_eq!(
            scalar(
                &state,
                "SELECT COUNT(*) FROM orders WHERE status = 'pending'"
            )
            .await,
            1
        );
        assert_eq!(
            scalar(&state, "SELECT COUNT(*) FROM order_payments").await,
            0
        );
    }

    #[tokio::test]
    async fn callback_reuses_a_pending_payment_and_rejects_refunded_orders() {
        let state = test_state().await;
        insert_plan(&state, "plan-1").await;
        insert_order(&state, "order-1", "plan-1").await;
        sqlx::query(
            "INSERT INTO order_payments
             (id, order_id, provider, transaction_id, amount_cents, status, created_at)
             VALUES ('payment-1', 'order-1', 'provider', 'tx-1', 100, 'pending',
                     '2026-01-01T00:00:00Z')",
        )
        .execute(&state.pool)
        .await
        .unwrap();
        let _ = process_payment_callback(&state, callback("order-1", "tx-1"))
            .await
            .unwrap();
        assert_eq!(
            scalar(&state, "SELECT COUNT(*) FROM order_payments").await,
            1
        );
        assert_eq!(
            scalar(
                &state,
                "SELECT COUNT(*) FROM order_payments WHERE status = 'succeeded'"
            )
            .await,
            1
        );

        insert_order(&state, "order-2", "plan-1").await;
        sqlx::query("UPDATE orders SET status = 'refunded' WHERE id = 'order-2'")
            .execute(&state.pool)
            .await
            .unwrap();
        assert!(
            process_payment_callback(&state, callback("order-2", "tx-2"))
                .await
                .is_err()
        );
        assert_eq!(
            scalar(
                &state,
                "SELECT COUNT(*) FROM orders WHERE id = 'order-2' AND status = 'refunded'"
            )
            .await,
            1
        );
    }

    #[tokio::test]
    async fn missing_or_ambiguous_payment_credentials_fail_closed() {
        let state = test_state().await;
        let headers = HeaderMap::new();
        assert!(
            verify_payment_callback_signature(&state, "provider", &headers, b"{}", None)
                .await
                .is_err()
        );
        for (id, name) in [("driver-1", "provider"), ("driver-2", "provider")] {
            sqlx::query(
                "INSERT INTO payment_drivers (id, name, driver, config, enabled, created_at)
                 VALUES (?, ?, 'http', '{}', 1, '2026-01-01T00:00:00Z')",
            )
            .bind(id)
            .bind(name)
            .execute(&state.pool)
            .await
            .unwrap();
        }
        assert!(
            verify_payment_callback_signature(&state, "provider", &headers, b"{}", None)
                .await
                .is_err()
        );
    }

    #[test]
    fn callback_status_and_amount_are_required() {
        let mut request = callback("order-1", "tx-1");
        request.status = None;
        assert!(super::validate_payment_callback_fields(&request).is_err());
        request.status = Some("succeeded".to_string());
        request.amount_cents = None;
        assert!(super::validate_payment_callback_fields(&request).is_err());
    }

    #[tokio::test]
    async fn admin_cannot_mark_paid_or_rewrite_completed_orders() {
        let state = test_state().await;
        insert_plan(&state, "plan-1").await;
        insert_order(&state, "order-1", "plan-1").await;
        let admin = AuthUser {
            id: "admin-1".to_string(),
            email: "admin@example.com".to_string(),
            name: "Admin".to_string(),
            role: "admin".to_string(),
        };
        let error = update_order_status(
            State(state.clone()),
            admin.clone(),
            AxumPath("order-1".to_string()),
            Json(StatusRequest {
                status: "paid".to_string(),
            }),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("verified payment callback"));
        assert_eq!(
            scalar(
                &state,
                "SELECT COUNT(*) FROM orders WHERE id = 'order-1' AND status = 'pending'"
            )
            .await,
            1
        );
        assert_eq!(
            scalar(&state, "SELECT COUNT(*) FROM payment_completions").await,
            0
        );

        let _ = process_payment_callback(&state, callback("order-1", "tx-1"))
            .await
            .unwrap();
        let error = update_order_status(
            State(state.clone()),
            admin,
            AxumPath("order-1".to_string()),
            Json(StatusRequest {
                status: "cancelled".to_string(),
            }),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("refund endpoint"));
        assert_eq!(
            scalar(
                &state,
                "SELECT COUNT(*) FROM orders WHERE id = 'order-1' AND status = 'paid'"
            )
            .await,
            1
        );
    }

    #[tokio::test]
    async fn legacy_empty_body_reuses_pending_and_completed_payments() {
        let state = test_state().await;
        insert_plan(&state, "plan-1").await;
        insert_order(&state, "order-1", "plan-1").await;
        sqlx::query(
            "INSERT INTO order_payments
             (id, order_id, provider, transaction_id, amount_cents, status, created_at)
             VALUES ('payment-1', 'order-1', 'provider', 'tx-1', 100, 'pending',
                     '2026-01-01T00:00:00Z')",
        )
        .execute(&state.pool)
        .await
        .unwrap();

        let request = legacy_payment_callback_request(&state, "provider", "order-1")
            .await
            .unwrap();
        assert_eq!(request.transaction_id, "tx-1");
        assert_eq!(request.amount_cents, Some(100));
        let first = process_payment_callback(&state, request).await.unwrap();
        assert_eq!(first.0["order"]["status"], "paid");

        let retry = legacy_payment_callback_request(&state, "provider", "order-1")
            .await
            .unwrap();
        let second = process_payment_callback(&state, retry).await.unwrap();
        assert_eq!(second.0["idempotent"], true);
        assert_eq!(
            scalar(&state, "SELECT COUNT(*) FROM order_payments").await,
            1
        );
        assert_eq!(
            scalar(&state, "SELECT COUNT(*) FROM payment_completions").await,
            1
        );

        insert_order(&state, "order-2", "plan-1").await;
        assert!(
            legacy_payment_callback_request(&state, "provider", "order-2")
                .await
                .is_err()
        );
        assert_eq!(
            scalar(
                &state,
                "SELECT COUNT(*) FROM orders WHERE id = 'order-2' AND status = 'pending'"
            )
            .await,
            1
        );
    }

    #[tokio::test]
    async fn concurrent_checkout_creates_only_one_pending_payment() {
        let state = test_state().await;
        insert_plan(&state, "plan-1").await;
        insert_order(&state, "order-1", "plan-1").await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let request_count = Arc::new(AtomicUsize::new(0));
        let server_count = request_count.clone();
        let server = tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let server_count = server_count.clone();
                tokio::spawn(async move {
                    let mut buffer = [0_u8; 8192];
                    let _ = socket.read(&mut buffer).await;
                    server_count.fetch_add(1, Ordering::SeqCst);
                    let body = r#"{"transaction_id":"tx-concurrent"}"#;
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    socket.write_all(response.as_bytes()).await.unwrap();
                });
            }
        });
        let config = serde_json::json!({
            "checkout_url": format!("http://{address}/checkout"),
            "webhook_secret": "secret"
        })
        .to_string();
        sqlx::query(
            "INSERT INTO payment_drivers (id, name, driver, config, enabled, created_at)
             VALUES ('driver-1', 'provider', 'http', ?, 1, '2026-01-01T00:00:00Z')",
        )
        .bind(config)
        .execute(&state.pool)
        .await
        .unwrap();
        let user = AuthUser {
            id: "user-1".to_string(),
            email: "user@example.com".to_string(),
            name: "User".to_string(),
            role: "user".to_string(),
        };
        let first = pay_order(
            State(state.clone()),
            user.clone(),
            AxumPath("order-1".to_string()),
            Json(PayRequest {
                provider: "provider".to_string(),
            }),
        );
        let second = pay_order(
            State(state.clone()),
            user,
            AxumPath("order-1".to_string()),
            Json(PayRequest {
                provider: "provider".to_string(),
            }),
        );
        let (first, second) = tokio::join!(first, second);
        let first = first.unwrap();
        let second = second.unwrap();
        server.abort();
        assert_eq!(request_count.load(Ordering::SeqCst), 1);
        assert_eq!(
            scalar(&state, "SELECT COUNT(*) FROM order_payments").await,
            1
        );
        assert_eq!(
            scalar(
                &state,
                "SELECT COUNT(*) FROM order_payments WHERE status = 'pending'"
            )
            .await,
            1
        );
        assert!(first.0["idempotent"] == true || second.0["idempotent"] == true);
        assert_eq!(first.0["payment"]["transaction_id"], "tx-concurrent");
        assert_eq!(second.0["payment"]["transaction_id"], "tx-concurrent");
    }

    #[tokio::test]
    async fn callback_can_finish_while_checkout_provider_is_in_flight() {
        let state = test_state().await;
        insert_plan(&state, "plan-1").await;
        insert_order(&state, "order-1", "plan-1").await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (started_sender, started_receiver) = tokio::sync::oneshot::channel();
        let (release_sender, release_receiver) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0_u8; 8192];
            let _ = socket.read(&mut buffer).await;
            started_sender.send(()).unwrap();
            release_receiver.await.unwrap();
            write_response(&mut socket, "200 OK", r#"{"transaction_id":"tx-callback"}"#).await;
        });
        install_driver(&state, address).await;
        let pay_state = state.clone();
        let pay_task = tokio::spawn(async move {
            let user = user();
            pay(&pay_state, &user).await
        });
        tokio::time::timeout(Duration::from_secs(2), started_receiver)
            .await
            .unwrap()
            .unwrap();

        let callback_result = tokio::time::timeout(
            Duration::from_secs(2),
            process_payment_callback(&state, callback("order-1", "tx-callback")),
        )
        .await;
        release_sender.send(()).unwrap();
        let callback_response = callback_result
            .expect("callback was blocked by the checkout provider call")
            .unwrap();
        assert_eq!(callback_response.0["order"]["status"], "paid");
        let pay_response = tokio::time::timeout(Duration::from_secs(2), pay_task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(pay_response.0["order"]["status"], "paid");
        assert_eq!(pay_response.0["payment"]["transaction_id"], "tx-callback");
        server.await.unwrap();
        assert_eq!(
            scalar(&state, "SELECT COUNT(*) FROM order_payments").await,
            1
        );
        assert_eq!(
            scalar(&state, "SELECT COUNT(*) FROM payment_completions").await,
            1
        );
        assert_eq!(
            scalar(
                &state,
                "SELECT COUNT(*) FROM order_payments WHERE status = 'succeeded'"
            )
            .await,
            1
        );
    }

    #[tokio::test]
    async fn failed_checkout_can_be_retried_without_a_stale_payment() {
        let state = test_state().await;
        insert_plan(&state, "plan-1").await;
        insert_order(&state, "order-1", "plan-1").await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let request_count = Arc::new(AtomicUsize::new(0));
        let server_count = request_count.clone();
        let server = tokio::spawn(async move {
            for index in 0..2 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buffer = [0_u8; 8192];
                let _ = socket.read(&mut buffer).await;
                server_count.fetch_add(1, Ordering::SeqCst);
                if index == 0 {
                    write_response(&mut socket, "500 Internal Server Error", "{}").await;
                } else {
                    write_response(&mut socket, "200 OK", r#"{"transaction_id":"tx-retry"}"#).await;
                }
            }
        });
        install_driver(&state, address).await;
        let user = user();
        assert!(pay(&state, &user).await.is_err());
        assert_eq!(
            scalar(&state, "SELECT COUNT(*) FROM order_payments").await,
            0
        );
        let response = pay(&state, &user).await.unwrap();
        server.await.unwrap();
        assert_eq!(request_count.load(Ordering::SeqCst), 2);
        assert_eq!(response.0["payment"]["transaction_id"], "tx-retry");
        assert_eq!(
            scalar(
                &state,
                "SELECT COUNT(*) FROM order_payments WHERE status = 'pending'"
            )
            .await,
            1
        );
    }
}

#[cfg(test)]
mod retry_tests {
    use super::{merge_retry_payload, requeue_logical_job};
    use serde_json::{json, Value};
    use sqlx::any::{install_default_drivers, AnyPoolOptions};
    use sqlx::AnyPool;

    async fn test_pool() -> AnyPool {
        install_default_drivers();
        let pool = AnyPoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        pool
    }

    #[test]
    fn retry_payload_merges_new_fields_without_dropping_existing_fields() {
        let merged = merge_retry_payload(
            r#"{"task_id":"task-1","provider":"keep","kind":"old"}"#,
            &json!({ "task_id": "task-1", "photo_id": "photo-1", "kind": "enhance" }),
        );

        assert_eq!(
            merged,
            json!({
                "task_id": "task-1",
                "provider": "keep",
                "photo_id": "photo-1",
                "kind": "enhance"
            })
        );
    }

    #[tokio::test]
    async fn retry_fallback_inserts_the_complete_payload() {
        let pool = test_pool().await;
        let payload = json!({
            "task_id": "task-1",
            "photo_id": "photo-1",
            "kind": "enhance"
        });
        let mut transaction = pool.begin().await.unwrap();
        let job_id = requeue_logical_job(
            &mut transaction,
            "user-1",
            "ai_task",
            false,
            "task_id",
            &payload,
        )
        .await
        .unwrap();
        transaction.commit().await.unwrap();

        let stored = sqlx::query_scalar::<_, String>("SELECT payload FROM jobs WHERE id = ?")
            .bind(&job_id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(serde_json::from_str::<Value>(&stored).unwrap(), payload);
    }

    #[tokio::test]
    async fn retry_requeues_and_repairs_an_existing_incomplete_job() {
        let pool = test_pool().await;
        sqlx::query(
            "INSERT INTO jobs
             (id, user_id, kind, status, payload, created_at, updated_at, generation)
             VALUES ('job-1', 'user-1', 'ai_task', 'failed', ?, '2026-01-01T00:00:00Z',
                     '2026-01-01T00:00:00Z', 3)",
        )
        .bind(r#"{"task_id":"task-1","provider":"keep"}"#)
        .execute(&pool)
        .await
        .unwrap();
        let mut transaction = pool.begin().await.unwrap();
        let job_id = requeue_logical_job(
            &mut transaction,
            "user-1",
            "ai_task",
            false,
            "task_id",
            &json!({
                "task_id": "task-1",
                "photo_id": "photo-1",
                "kind": "enhance"
            }),
        )
        .await
        .unwrap();
        transaction.commit().await.unwrap();

        assert_eq!(job_id, "job-1");
        let row = sqlx::query_as::<_, (String, String, i64)>(
            "SELECT status, payload, generation FROM jobs WHERE id = 'job-1'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(row.0, "queued");
        assert_eq!(row.2, 4);
        assert_eq!(
            serde_json::from_str::<Value>(&row.1).unwrap(),
            json!({
                "task_id": "task-1",
                "provider": "keep",
                "photo_id": "photo-1",
                "kind": "enhance"
            })
        );
    }
}

#[cfg(test)]
mod security_tests {
    use super::*;

    fn ip(value: &str) -> IpAddr {
        value.parse().unwrap()
    }

    #[test]
    fn direct_clients_cannot_spoof_forwarding_headers() {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", HeaderValue::from_static("203.0.113.9"));
        headers.insert("x-real-ip", HeaderValue::from_static("198.51.100.9"));
        assert_eq!(
            client_key_from_parts(Some(ip("192.0.2.10")), &headers, &[]),
            "192.0.2.10"
        );
    }

    #[test]
    fn trusted_proxy_chain_uses_the_first_untrusted_hop_from_the_right() {
        let trusted = vec![ip("10.0.0.1"), ip("10.0.0.2")];
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-for",
            HeaderValue::from_static("198.51.100.8, 203.0.113.9, 10.0.0.1"),
        );
        assert_eq!(
            client_key_from_parts(Some(ip("10.0.0.2")), &headers, &trusted),
            "203.0.113.9"
        );
    }

    #[test]
    fn malformed_forwarding_headers_fall_back_to_the_trusted_peer() {
        let trusted = vec![ip("10.0.0.2")];
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", HeaderValue::from_static("not-an-ip"));
        headers.insert("x-real-ip", HeaderValue::from_static("203.0.113.9"));
        assert_eq!(
            client_key_from_parts(Some(ip("10.0.0.2")), &headers, &trusted),
            "10.0.0.2"
        );
    }

    #[test]
    fn album_grant_tokens_are_256_bits_and_only_hashed_for_storage() {
        let token = new_token();
        assert_eq!(token.len(), 64);
        assert_eq!(hex::decode(token_hash(&token)).unwrap().len(), 32);
        assert_ne!(token, token_hash(&token));
    }

    #[test]
    fn image_metadata_comes_from_the_decoded_format() {
        assert_eq!(
            image_details(image::ImageFormat::Png).unwrap(),
            ("png", "image/png")
        );
        assert_eq!(
            image_details(image::ImageFormat::Jpeg).unwrap(),
            ("jpg", "image/jpeg")
        );
        assert!(image_details(image::ImageFormat::Bmp).is_err());
    }
}

#[cfg(test)]
mod capacity_tests {
    use super::{reserve_capacity, DEFAULT_USER_CAPACITY_BYTES};
    use crate::config::Config;
    use crate::rate_limit::RateLimiter;
    use crate::state::AppState;
    use crate::storage::Storage;
    use sqlx::any::{install_default_drivers, AnyPoolOptions};
    use std::sync::Arc;

    async fn test_state() -> AppState {
        install_default_drivers();
        let pool = AnyPoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        let config = Config {
            bind_addr: "127.0.0.1:0".to_string(),
            database_url: "sqlite::memory:".to_string(),
            redis_url: None,
            upload_dir: std::env::temp_dir(),
            public_base_url: "http://127.0.0.1".to_string(),
            cors_origins: vec![],
            trusted_proxies: vec![],
            album_grant_ttl_seconds: 900,
            rate_limit_per_minute: 0,
            license_mode: "local".to_string(),
            version: "test".to_string(),
            brand: "test".to_string(),
        };
        let storage = Storage::from_config(&config).unwrap();
        AppState {
            pool,
            redis: None,
            config: Arc::new(config),
            rate_limiter: Arc::new(RateLimiter::per_minute(0)),
            storage,
        }
    }

    #[tokio::test]
    async fn missing_capacity_row_includes_existing_photo_usage() {
        let state = test_state().await;
        let existing = DEFAULT_USER_CAPACITY_BYTES - 100;
        sqlx::query(
            "INSERT INTO users (id, email, name, password_hash, role, created_at)
             VALUES ('user-1', 'user-1@example.com', 'User', 'hash', 'user',
                     '2026-01-01T00:00:00Z')",
        )
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO photos
             (id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at)
             VALUES ('photo-1', 'user-1', NULL, 'photo.png', 'user-1/photo.png', NULL,
                     'image/png', ?, 1, 1, '2026-01-01T00:00:00Z')",
        )
        .bind(existing)
        .execute(&state.pool)
        .await
        .unwrap();

        assert!(reserve_capacity(&state, "user-1", 200).await.is_err());
        let used = sqlx::query_scalar::<_, i64>(
            "SELECT used_bytes FROM user_capacities WHERE user_id = 'user-1'",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(used, existing);

        reserve_capacity(&state, "user-1", 50).await.unwrap();
        let used = sqlx::query_scalar::<_, i64>(
            "SELECT used_bytes FROM user_capacities WHERE user_id = 'user-1'",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(used, existing + 50);
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::{
        admin_delete_photo, admin_photo_trash, begin_upload, delete_photo, delete_user,
        purge_trashed_photo, restore_trashed_photo, retry_transient_database_operation,
        track_upload_files, AuthUser, AxumPath, Query, State,
    };
    use crate::config::Config;
    use crate::models::{ExploreQuery, Photo};
    use crate::rate_limit::RateLimiter;
    use crate::state::AppState;
    use crate::storage::Storage;
    use sqlx::any::{install_default_drivers, AnyPoolOptions};
    use std::collections::HashSet;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn test_photo(id: &str, path: &str, size: i64) -> Photo {
        Photo {
            id: id.to_string(),
            user_id: "user-1".to_string(),
            album_id: None,
            filename: "photo.png".to_string(),
            path: path.to_string(),
            thumbnail_path: Some(format!("user-1/{id}-thumb.png")),
            mime: "image/png".to_string(),
            size,
            width: Some(1),
            height: Some(1),
            created_at: "2026-01-01T00:00:00Z".to_string(),
        }
    }

    fn auth(id: &str, role: &str) -> AuthUser {
        AuthUser {
            id: id.to_string(),
            email: format!("{id}@example.com"),
            name: id.to_string(),
            role: role.to_string(),
        }
    }

    async fn recovery_state() -> (AppState, PathBuf) {
        install_default_drivers();
        let pool = AnyPoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        let upload_dir =
            std::env::temp_dir().join(format!("oneimg-recovery-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&upload_dir).unwrap();
        let config = Config {
            bind_addr: "127.0.0.1:0".to_string(),
            database_url: "sqlite::memory:".to_string(),
            redis_url: None,
            upload_dir: upload_dir.clone(),
            public_base_url: "http://127.0.0.1".to_string(),
            cors_origins: vec![],
            trusted_proxies: vec![],
            album_grant_ttl_seconds: 900,
            rate_limit_per_minute: 0,
            license_mode: "local".to_string(),
            version: "test".to_string(),
            brand: "test".to_string(),
        };
        let storage = Storage::from_config(&config).unwrap();
        for (id, role) in [("user-1", "user"), ("admin-1", "admin")] {
            sqlx::query(
                "INSERT INTO users (id, email, name, password_hash, role, created_at)
                 VALUES (?, ?, ?, 'hash', ?, '2026-01-01T00:00:00Z')",
            )
            .bind(id)
            .bind(format!("{id}@example.com"))
            .bind(id)
            .bind(role)
            .execute(&pool)
            .await
            .unwrap();
        }
        (
            AppState {
                pool,
                redis: None,
                config: Arc::new(config),
                rate_limiter: Arc::new(RateLimiter::per_minute(0)),
                storage,
            },
            upload_dir,
        )
    }

    #[tokio::test]
    async fn interrupted_upload_is_recovered_without_losing_or_retaining_quota() {
        let (state, upload_dir) = recovery_state().await;
        let photo = test_photo("interrupted", "user-1/interrupted.png", 42);
        begin_upload(&state, &photo).await.unwrap();
        state
            .storage
            .write(&photo.path, b"original-bytes".to_vec())
            .await
            .unwrap();
        state
            .storage
            .write(photo.thumbnail_path.as_deref().unwrap(), b"thumb".to_vec())
            .await
            .unwrap();
        let used = sqlx::query_scalar::<_, i64>(
            "SELECT used_bytes FROM user_capacities WHERE user_id = 'user-1'",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(used, 42);

        assert_eq!(
            crate::worker::recover_interrupted_uploads_on_startup(
                &state.pool,
                "2026-01-01T00:00:01Z",
            )
            .await
            .unwrap(),
            1
        );
        crate::worker::process_object_cleanup(&state.pool, &state.storage)
            .await
            .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM upload_intents")
                .fetch_one(&state.pool)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT used_bytes FROM user_capacities WHERE user_id = 'user-1'"
            )
            .fetch_one(&state.pool)
            .await
            .unwrap(),
            0
        );
        assert!(!upload_dir.join(&photo.path).exists());
        assert!(!upload_dir
            .join(photo.thumbnail_path.as_deref().unwrap())
            .exists());

        state
            .storage
            .write(&photo.path, b"late-write".to_vec())
            .await
            .unwrap();
        track_upload_files(&state, &photo).await.unwrap();
        crate::worker::process_object_cleanup(&state.pool, &state.storage)
            .await
            .unwrap();
        assert!(!upload_dir.join(&photo.path).exists());
    }

    #[tokio::test]
    async fn deleting_a_user_durably_removes_export_zip_files() {
        let (state, upload_dir) = recovery_state().await;
        let export_path = "exports/export-1.zip";
        state
            .storage
            .write(export_path, b"zip".to_vec())
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO photo_exports
             (id, user_id, format, status, file_path, error, created_at, updated_at)
             VALUES ('export-1', 'user-1', 'zip', 'completed', ?, NULL,
                     '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        )
        .bind(export_path)
        .execute(&state.pool)
        .await
        .unwrap();

        let _ = delete_user(
            State(state.clone()),
            auth("admin-1", "admin"),
            AxumPath("user-1".to_string()),
        )
        .await
        .unwrap();
        assert!(!upload_dir.join(export_path).exists());
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM worker_object_cleanup")
                .fetch_one(&state.pool)
                .await
                .unwrap(),
            0
        );
    }

    #[tokio::test]
    async fn admin_delete_moves_photo_to_trash_and_restore_keeps_quota() {
        let (state, upload_dir) = recovery_state().await;
        let photo = test_photo("trashable", "user-1/trashable.png", 12);
        sqlx::query(
            "INSERT INTO photos
             (id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at)
             VALUES (?, ?, NULL, ?, ?, ?, ?, ?, 1, 1, ?)",
        )
        .bind(&photo.id)
        .bind(&photo.user_id)
        .bind(&photo.filename)
        .bind(&photo.path)
        .bind(&photo.thumbnail_path)
        .bind(&photo.mime)
        .bind(photo.size)
        .bind(&photo.created_at)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO shares (id, photo_id, token, expires_at, created_at)
             VALUES ('share-1', ?, 'share-token', NULL, '2026-01-01T00:00:00Z')",
        )
        .bind(&photo.id)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO user_capacities
             (user_id, capacity_bytes, used_bytes, updated_at)
             VALUES ('user-1', 1000, 12, '2026-01-01T00:00:00Z')",
        )
        .execute(&state.pool)
        .await
        .unwrap();
        std::fs::create_dir_all(upload_dir.join("user-1")).unwrap();
        state
            .storage
            .write(&photo.path, b"original".to_vec())
            .await
            .unwrap();
        state
            .storage
            .write(photo.thumbnail_path.as_deref().unwrap(), b"thumb".to_vec())
            .await
            .unwrap();

        let _ = admin_delete_photo(
            State(state.clone()),
            auth("admin-1", "admin"),
            AxumPath(photo.id.clone()),
        )
        .await
        .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM photo_trash")
                .fetch_one(&state.pool)
                .await
                .unwrap(),
            1
        );
        assert!(upload_dir.join(&photo.path).exists());
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM shares")
                .fetch_one(&state.pool)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM photo_trash_shares")
                .fetch_one(&state.pool)
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT used_bytes FROM user_capacities WHERE user_id = 'user-1'"
            )
            .fetch_one(&state.pool)
            .await
            .unwrap(),
            12
        );

        let _ = restore_trashed_photo(
            State(state.clone()),
            auth("admin-1", "admin"),
            AxumPath(photo.id.clone()),
        )
        .await
        .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM photos WHERE id = ?")
                .bind(&photo.id)
                .fetch_one(&state.pool)
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM shares")
                .fetch_one(&state.pool)
                .await
                .unwrap(),
            1
        );
        let _ = admin_delete_photo(
            State(state.clone()),
            auth("admin-1", "admin"),
            AxumPath(photo.id.clone()),
        )
        .await
        .unwrap();
        let _ = purge_trashed_photo(
            State(state.clone()),
            auth("admin-1", "admin"),
            AxumPath(photo.id.clone()),
        )
        .await
        .unwrap();
        assert!(!upload_dir.join(&photo.path).exists());
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM photo_trash_shares")
                .fetch_one(&state.pool)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT used_bytes FROM user_capacities WHERE user_id = 'user-1'"
            )
            .fetch_one(&state.pool)
            .await
            .unwrap(),
            0
        );
    }

    #[tokio::test]
    async fn user_delete_remains_permanent_and_releases_quota() {
        let (state, upload_dir) = recovery_state().await;
        let photo = test_photo("user-delete", "user-1/user-delete.png", 7);
        sqlx::query(
            "INSERT INTO photos
             (id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at)
             VALUES (?, 'user-1', NULL, 'delete.png', ?, NULL, 'image/png', 7, 1, 1,
                     '2026-01-01T00:00:00Z')",
        )
        .bind(&photo.id)
        .bind(&photo.path)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO user_capacities (user_id, capacity_bytes, used_bytes, updated_at)
             VALUES ('user-1', 100, 7, '2026-01-01T00:00:00Z')",
        )
        .execute(&state.pool)
        .await
        .unwrap();
        state
            .storage
            .write(&photo.path, b"deleted".to_vec())
            .await
            .unwrap();

        let _ = delete_photo(
            State(state.clone()),
            auth("user-1", "user"),
            AxumPath(photo.id),
        )
        .await
        .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM photo_trash")
                .fetch_one(&state.pool)
                .await
                .unwrap(),
            0
        );
        assert!(!upload_dir.join(&photo.path).exists());
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT used_bytes FROM user_capacities WHERE user_id = 'user-1'"
            )
            .fetch_one(&state.pool)
            .await
            .unwrap(),
            0
        );
    }

    #[tokio::test]
    async fn admin_trash_pagination_reaches_the_fifty_first_photo() {
        let (state, upload_dir) = recovery_state().await;
        sqlx::query(
            "WITH RECURSIVE sequence(value) AS (
                 SELECT 1
                 UNION ALL
                 SELECT value + 1 FROM sequence WHERE value < 51
             )
             INSERT INTO photo_trash
             (id, user_id, album_id, filename, path, thumbnail_path, mime, size, width,
              height, created_at, deleted_at, deleted_by)
             SELECT printf('trash-%02d', value), 'user-1', NULL,
                    printf('trash-%02d.png', value), printf('user-1/trash-%02d.png', value),
                    printf('user-1/trash-%02d-thumb.png', value), 'image/png', 1, 1, 1,
                    '2026-01-01T00:00:00Z',
                    printf('2026-01-01T00:00:%02dZ', value), 'admin-1'
             FROM sequence",
        )
        .execute(&state.pool)
        .await
        .unwrap();

        let first = admin_photo_trash(
            State(state.clone()),
            auth("admin-1", "admin"),
            Query(ExploreQuery {
                page: Some(1),
                per_page: Some(50),
                search: None,
            }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(first["data"].as_array().unwrap().len(), 50);
        assert_eq!(first["meta"]["page"], 1);
        assert_eq!(first["meta"]["per_page"], 50);
        assert_eq!(first["meta"]["total"], 51);

        let second = admin_photo_trash(
            State(state.clone()),
            auth("admin-1", "admin"),
            Query(ExploreQuery {
                page: Some(2),
                per_page: Some(50),
                search: None,
            }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(second["data"].as_array().unwrap().len(), 1);
        assert_eq!(second["meta"]["page"], 2);
        assert_eq!(second["meta"]["total"], 51);
        assert_eq!(second["data"][0]["id"], "trash-01");

        let _ = std::fs::remove_dir_all(upload_dir);
    }

    #[tokio::test]
    async fn admin_trash_pagination_is_unique_when_delete_times_match() {
        let (state, upload_dir) = recovery_state().await;
        sqlx::query(
            "WITH RECURSIVE sequence(value) AS (
                 SELECT 1
                 UNION ALL
                 SELECT value + 1 FROM sequence WHERE value < 501
             )
             INSERT INTO photo_trash
             (id, user_id, album_id, filename, path, thumbnail_path, mime, size, width,
              height, created_at, deleted_at, deleted_by)
             SELECT printf('same-second-%03d', value), 'user-1', NULL,
                    printf('same-second-%03d.png', value),
                    printf('user-1/same-second-%03d.png', value), NULL, 'image/png', 1, 1, 1,
                    '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', 'admin-1'
             FROM sequence",
        )
        .execute(&state.pool)
        .await
        .unwrap();

        for per_page in [20_i64, 50, 100] {
            let mut ids = HashSet::new();
            let page_count = (501 + per_page - 1) / per_page;
            for page in 1..=page_count {
                let response = admin_photo_trash(
                    State(state.clone()),
                    auth("admin-1", "admin"),
                    Query(ExploreQuery {
                        page: Some(page),
                        per_page: Some(per_page),
                        search: None,
                    }),
                )
                .await
                .unwrap()
                .0;
                for row in response["data"].as_array().unwrap() {
                    ids.insert(row["id"].as_str().unwrap().to_string());
                }
            }
            assert_eq!(ids.len(), 501, "per_page={per_page}");
        }
        let _ = std::fs::remove_dir_all(upload_dir);
    }

    #[tokio::test]
    async fn photo_trash_move_retries_transient_database_locks() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let result = retry_transient_database_operation(true, {
            let attempts = attempts.clone();
            move || {
                let call = attempts.fetch_add(1, Ordering::SeqCst);
                async move {
                    if call < 2 {
                        Err(crate::error::AppError::internal("deadlock"))
                    } else {
                        Ok(true)
                    }
                }
            }
        })
        .await
        .unwrap();
        assert!(result);
        assert_eq!(attempts.load(Ordering::SeqCst), 3);

        let attempts = Arc::new(AtomicUsize::new(0));
        let error = retry_transient_database_operation(true, {
            let attempts = attempts.clone();
            move || {
                attempts.fetch_add(1, Ordering::SeqCst);
                async { Err::<bool, _>(crate::error::AppError::internal("lock wait timeout")) }
            }
        })
        .await
        .unwrap_err();
        assert!(error.is_transient_database_error());
        assert_eq!(attempts.load(Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn direct_file_queries_use_both_path_indexes() {
        let (state, upload_dir) = recovery_state().await;
        let rows = sqlx::query_as::<_, (i64, i64, i64, String)>(
            "EXPLAIN QUERY PLAN
             SELECT id FROM photos WHERE path = ? OR thumbnail_path = ?",
        )
        .bind("user-1/photo.png")
        .bind("user-1/photo-thumb.png")
        .fetch_all(&state.pool)
        .await
        .unwrap();
        let plan = rows
            .into_iter()
            .map(|row| row.3)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(plan.contains("idx_photos_path"), "{plan}");
        assert!(plan.contains("idx_photos_thumbnail_path"), "{plan}");
        let _ = std::fs::remove_dir_all(upload_dir);
    }
}
