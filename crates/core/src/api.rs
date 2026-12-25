use crate::auth::{
    clear_session_cookie, hash_password, issue_token, new_token, session_cookie,
    token_from_headers, token_hash, verify_password, AuthUser, OptionalAuthUser,
};
use crate::error::AppError;
use crate::license;
use crate::models::{
    AiDriver, AiTask, AiTaskRequest, Album, AlbumAccessQuery, AlbumPasswordRequest,
    AlbumPhotosRequest, AlbumRequest, AlbumTagsRequest, AlbumUpdateRequest, AssignGroupRequest,
    AuthResponse, AutoDeleteRequest, CapacityRequest, ContentRequest, Coupon, CouponRedemption,
    CouponRequest, DriverRequest, EmailRequest, ExploreQuery, ExportRequest, Feedback, Group,
    GroupRequest, InstallRequest, Job, JobQuery, LoginRequest, MailDriver, Notice, Notification,
    NotificationRequest, OAuthBind, OAuthBindRequest, OAuthProvider, Order, OrderPayment,
    OrderQuery, OrderRequest, Page, PageRequest, PasswordRequest, PayRequest,
    PaymentCallbackRequest, PaymentDriver, PhoneRequest, Photo, PhotoExport, PhotoIdsRequest,
    PhotoQuery, PhotoUpdateRequest, Plan, PlanRequest, ProcessRequest, ProfileRequest,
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
use sqlx::{FromRow, QueryBuilder};
use std::collections::HashMap;
use std::io::Cursor;
use std::net::SocketAddr;
use std::path::Path;
use tower_http::cors::{AllowHeaders, CorsLayer};
use tower_http::trace::TraceLayer;
use uuid::Uuid;

const MAX_UPLOAD_BYTES: usize = 64 * 1024 * 1024;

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
            get(get_photo).delete(delete_photo),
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

fn client_key(request: &Request) -> String {
    if let Some(forwarded) = request
        .headers()
        .get("x-forwarded-for")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return forwarded.to_string();
    }
    if let Some(real_ip) = request
        .headers()
        .get("x-real-ip")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return real_ip.to_string();
    }
    request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|connect| connect.0.ip().to_string())
        .unwrap_or_else(|| "unknown".to_string())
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

    let decision = state.rate_limiter.check(&client_key(&request));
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

async fn changelog() -> Json<Value> {
    Json(json!({
        "current_version": "2.5.2",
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
    if let Some(id) =
        sqlx::query_scalar::<_, String>("SELECT id FROM users WHERE id = 'system-guest'")
            .fetch_optional(&state.pool)
            .await?
    {
        return Ok(id);
    }
    if user_count(&state.pool).await? == 0 {
        return Err(AppError::bad_request(
            "authentication is required before installation",
        ));
    }
    sqlx::query(
        "INSERT INTO users (id, email, name, password_hash, role, created_at)
         VALUES ('system-guest', 'system-guest@oneimg.local', 'Guest', '!', 'guest', ?)",
    )
    .bind(now())
    .execute(&state.pool)
    .await?;
    Ok("system-guest".to_string())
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
    state.storage.write(&relative_path, processed).await?;
    let thumbnail_relative = format!("{}/{}-thumb.png", user.id, new_id);
    let mut thumbnail_cursor = Cursor::new(Vec::new());
    image
        .thumbnail(512, 512)
        .write_to(&mut thumbnail_cursor, image::ImageFormat::Png)
        .map_err(|error| AppError::internal(error.to_string()))?;
    state
        .storage
        .write(&thumbnail_relative, thumbnail_cursor.into_inner())
        .await?;
    if let Err(error) = reserve_capacity(&state, &user.id, processed_size).await {
        let _ = state.storage.delete(&relative_path).await;
        let _ = state.storage.delete(&thumbnail_relative).await;
        return Err(error);
    }
    let photo = Photo {
        id: new_id,
        user_id: user.id,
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
    .execute(&state.pool)
    .await?;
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
        let mime = field
            .content_type()
            .map(ToString::to_string)
            .unwrap_or_else(|| "application/octet-stream".to_string());
        let bytes = field
            .bytes()
            .await
            .map_err(|error| AppError::bad_request(error.to_string()))?;
        if bytes.len() > MAX_UPLOAD_BYTES {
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
        let relative_path = format!("{}/{}.{}", user_id, id, extension);
        state.storage.write(&relative_path, bytes.to_vec()).await?;
        let image = image::load_from_memory(&bytes)
            .map_err(|_| AppError::bad_request("file is not a supported image"))?;
        let (width, height) = (Some(image.width() as i64), Some(image.height() as i64));
        let thumbnail = image.thumbnail(512, 512);
        let thumbnail_relative = format!("{}/{}-thumb.png", user_id, id);
        let mut thumbnail_cursor = Cursor::new(Vec::new());
        thumbnail
            .write_to(&mut thumbnail_cursor, image::ImageFormat::Png)
            .map_err(|error| AppError::internal(error.to_string()))?;
        state
            .storage
            .write(&thumbnail_relative, thumbnail_cursor.into_inner())
            .await?;
        let thumbnail_path = Some(thumbnail_relative);
        let photo = Photo {
            id,
            user_id: user_id.to_string(),
            album_id: None,
            filename,
            path: relative_path,
            thumbnail_path,
            mime,
            size: bytes.len() as i64,
            width,
            height,
            created_at: now(),
        };
        if let Err(error) = reserve_capacity(state, user_id, photo.size).await {
            let _ = state.storage.delete(&photo.path).await;
            if let Some(thumbnail_path) = &photo.thumbnail_path {
                let _ = state.storage.delete(thumbnail_path).await;
            }
            return Err(error);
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
        .execute(&state.pool)
        .await?;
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
    sqlx::query("DELETE FROM photos WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    release_capacity(&state, &photo.user_id, photo.size).await?;
    state.storage.delete(&photo.path).await?;
    if let Some(thumbnail_path) = photo.thumbnail_path {
        state.storage.delete(&thumbnail_path).await?;
    }
    Ok(Json(json!({ "deleted": true, "id": id })))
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
        sqlx::query("DELETE FROM photos WHERE id = ?")
            .bind(&photo.id)
            .execute(&state.pool)
            .await?;
        let _ = state.storage.delete(&photo.path).await;
        if let Some(thumbnail_path) = &photo.thumbnail_path {
            let _ = state.storage.delete(thumbnail_path).await;
        }
        release_capacity(&state, &photo.user_id, photo.size).await?;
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
    sqlx::query("UPDATE albums SET password_hash = ? WHERE id = ?")
        .bind(password_hash)
        .bind(&id)
        .execute(&state.pool)
        .await?;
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
    sqlx::query("UPDATE albums SET password_hash = NULL WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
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
    sqlx::query("DELETE FROM albums WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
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
    .await?
    .unwrap_or(UserCapacity {
        user_id: user.id,
        capacity_bytes: 0,
        used_bytes: 0,
        expires_at: None,
        updated_at: now(),
    });
    Ok(Json(json!({ "data": capacity })))
}

async fn delete_user_capacity(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, AppError> {
    if id != user.id && id != "current" {
        return Err(AppError::not_found("capacity not found"));
    }
    sqlx::query("DELETE FROM user_capacities WHERE user_id = ?")
        .bind(&user.id)
        .execute(&state.pool)
        .await?;
    Ok(Json(json!({ "removed": true, "user_id": user.id })))
}

async fn reserve_capacity(state: &AppState, user_id: &str, bytes: i64) -> Result<(), AppError> {
    let current = sqlx::query_as::<_, UserCapacity>(
        "SELECT user_id, capacity_bytes, used_bytes, expires_at, updated_at
         FROM user_capacities WHERE user_id = ?",
    )
    .bind(user_id)
    .fetch_optional(&state.pool)
    .await?;
    let capacity_bytes = current
        .as_ref()
        .map(|value| value.capacity_bytes)
        .unwrap_or(0);
    let used_bytes = current.as_ref().map(|value| value.used_bytes).unwrap_or(0);
    if capacity_bytes > 0 && used_bytes + bytes > capacity_bytes {
        return Err(AppError::bad_request("user capacity exceeded"));
    }
    let capacity_sql = if is_mysql(state) {
        "INSERT INTO user_capacities (user_id, capacity_bytes, used_bytes, updated_at)
         VALUES (?, ?, ?, ?)
         ON DUPLICATE KEY UPDATE
           used_bytes = user_capacities.used_bytes + VALUES(used_bytes),
           updated_at = VALUES(updated_at)"
    } else {
        "INSERT INTO user_capacities (user_id, capacity_bytes, used_bytes, updated_at)
         VALUES (?, ?, ?, ?)
         ON CONFLICT(user_id) DO UPDATE SET
           used_bytes = user_capacities.used_bytes + excluded.used_bytes,
           updated_at = excluded.updated_at"
    };
    sqlx::query(capacity_sql)
        .bind(user_id)
        .bind(capacity_bytes)
        .bind(bytes)
        .bind(now())
        .execute(&state.pool)
        .await?;
    Ok(())
}

async fn release_capacity(state: &AppState, user_id: &str, bytes: i64) -> Result<(), AppError> {
    let capacity_sql = if is_mysql(state) {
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
        .bind(now())
        .bind(user_id)
        .execute(&state.pool)
        .await?;
    Ok(())
}

async fn apply_plan_to_user(
    state: &AppState,
    user_id: &str,
    plan_id: &str,
) -> Result<(), AppError> {
    let plan = sqlx::query_as::<_, Plan>(
        "SELECT id, name, price_cents, capacity_bytes, duration_days, enabled, created_at
         FROM plans WHERE id = ?",
    )
    .bind(plan_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("plan not found"))?;
    let current = sqlx::query_as::<_, UserCapacity>(
        "SELECT user_id, capacity_bytes, used_bytes, expires_at, updated_at
         FROM user_capacities WHERE user_id = ?",
    )
    .bind(user_id)
    .fetch_optional(&state.pool)
    .await?;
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
    let capacity_sql = if is_mysql(state) {
        "INSERT INTO user_capacities
         (user_id, capacity_bytes, used_bytes, expires_at, updated_at)
         VALUES (?, ?, 0, ?, ?)
         ON DUPLICATE KEY UPDATE
           capacity_bytes = VALUES(capacity_bytes),
           expires_at = VALUES(expires_at),
           updated_at = VALUES(updated_at)"
    } else {
        "INSERT INTO user_capacities
         (user_id, capacity_bytes, used_bytes, expires_at, updated_at)
         VALUES (?, ?, 0, ?, ?)
         ON CONFLICT(user_id) DO UPDATE SET
           capacity_bytes = excluded.capacity_bytes,
           expires_at = excluded.expires_at,
           updated_at = excluded.updated_at"
    };
    sqlx::query(capacity_sql)
        .bind(user_id)
        .bind(capacity_bytes)
        .bind(expires_at)
        .bind(now())
        .execute(&state.pool)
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
    AxumPath(id): AxumPath<String>,
    Query(query): Query<AlbumAccessQuery>,
) -> Result<Json<Value>, AppError> {
    let password_hash =
        sqlx::query_scalar::<_, Option<String>>("SELECT password_hash FROM albums WHERE id = ?")
            .bind(&id)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(|| AppError::not_found("album not found"))?;
    verify_album_password(password_hash.as_deref(), query.password.as_deref())?;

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
    AxumPath(id): AxumPath<String>,
    Json(request): Json<AlbumPasswordRequest>,
) -> Result<Json<Value>, AppError> {
    let password_hash =
        sqlx::query_scalar::<_, Option<String>>("SELECT password_hash FROM albums WHERE id = ?")
            .bind(&id)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(|| AppError::not_found("album not found"))?;
    if let Some(password_hash) = password_hash {
        if !verify_password(&request.password, &password_hash) {
            return Err(AppError::bad_request("album password is incorrect"));
        }
    }
    Ok(Json(json!({ "unlocked": true, "album_id": id })))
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
    password: Option<&str>,
) -> Result<(), AppError> {
    let Some(album_id) = photo.album_id.as_deref() else {
        return Ok(());
    };
    let password_hash =
        sqlx::query_scalar::<_, Option<String>>("SELECT password_hash FROM albums WHERE id = ?")
            .bind(album_id)
            .fetch_optional(&state.pool)
            .await?
            .flatten();
    verify_album_password(password_hash.as_deref(), password)
}

async fn create_job(
    state: &AppState,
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
    .bind(serde_json::to_string(payload).unwrap_or_else(|_| "{}".to_string()))
    .bind(&timestamp)
    .bind(&timestamp)
    .execute(&state.pool)
    .await?;
    if let Some(redis) = &state.redis {
        let mut connection = redis.clone();
        let result: Result<String, redis::RedisError> = connection
            .xadd("lsky:queue:jobs", "*", &[("job_id", id.as_str())])
            .await;
        if let Err(error) = result {
            tracing::warn!(%error, job_id = %id, "failed to publish job to Redis Streams");
        }
    }
    Ok(id)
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
        created_at: now(),
        updated_at: now(),
    };
    sqlx::query(
        "INSERT INTO photo_exports (id, user_id, format, status, file_path, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&export.id)
    .bind(&export.user_id)
    .bind(&export.format)
    .bind(&export.status)
    .bind(&export.file_path)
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
        "SELECT id, user_id, format, status, file_path, created_at, updated_at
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
        "SELECT id, user_id, format, status, file_path, created_at, updated_at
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
        "SELECT id, user_id, format, status, file_path, created_at, updated_at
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
    let provider = request.provider;
    let transaction_id = payment_transaction_id(&state, &provider, &order).await?;
    let payment = OrderPayment {
        id: Uuid::new_v4().to_string(),
        order_id: order.id.clone(),
        provider,
        transaction_id,
        amount_cents: order.amount_cents,
        status: "succeeded".to_string(),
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
    .execute(&state.pool)
    .await?;
    sqlx::query("UPDATE orders SET status = 'paid', updated_at = ? WHERE id = ?")
        .bind(now())
        .bind(&order.id)
        .execute(&state.pool)
        .await?;
    apply_plan_to_user(&state, &order.user_id, &order.plan_id).await?;
    create_job(
        &state,
        &user.id,
        "payment_received",
        &json!({ "order_id": order.id, "payment_id": payment.id }),
    )
    .await?;
    let paid_order = sqlx::query_as::<_, Order>(
        "SELECT id, user_id, plan_id, amount_cents, status, created_at, updated_at
         FROM orders WHERE id = ?",
    )
    .bind(&order.id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(json!({ "order": paid_order, "payment": payment })))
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
    let order = sqlx::query_as::<_, Order>(
        "SELECT id, user_id, plan_id, amount_cents, status, created_at, updated_at
         FROM orders WHERE id = ?",
    )
    .bind(&request.order_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("order not found"))?;
    if order.status == "paid" {
        return Ok(Json(json!({
            "order": order,
            "idempotent": true
        })));
    }
    let payment = OrderPayment {
        id: Uuid::new_v4().to_string(),
        order_id: order.id.clone(),
        provider: request.provider,
        transaction_id: request.transaction_id,
        amount_cents: order.amount_cents,
        status: request.status.unwrap_or_else(|| "succeeded".to_string()),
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
    .execute(&state.pool)
    .await?;
    sqlx::query("UPDATE orders SET status = 'paid', updated_at = ? WHERE id = ?")
        .bind(now())
        .bind(&order.id)
        .execute(&state.pool)
        .await?;
    apply_plan_to_user(state, &order.user_id, &order.plan_id).await?;
    create_job(
        state,
        &order.user_id,
        "payment_received",
        &json!({ "order_id": order.id, "payment_id": payment.id }),
    )
    .await?;
    let paid_order = sqlx::query_as::<_, Order>(
        "SELECT id, user_id, plan_id, amount_cents, status, created_at, updated_at
         FROM orders WHERE id = ?",
    )
    .bind(&order.id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(json!({ "order": paid_order, "payment": payment })))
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
    let order = sqlx::query_as::<_, Order>(
        "SELECT id, user_id, plan_id, amount_cents, status, created_at, updated_at
         FROM orders WHERE id = ?",
    )
    .bind(&out_trade_no)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("order not found"))?;
    if order.status == "paid" {
        return Ok(Json(json!({ "order": order, "idempotent": true })));
    }
    let payment = OrderPayment {
        id: Uuid::new_v4().to_string(),
        order_id: order.id.clone(),
        provider,
        transaction_id: out_trade_no,
        amount_cents: order.amount_cents,
        status: "succeeded".to_string(),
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
    .execute(&state.pool)
    .await?;
    sqlx::query("UPDATE orders SET status = 'paid', updated_at = ? WHERE id = ?")
        .bind(now())
        .bind(&order.id)
        .execute(&state.pool)
        .await?;
    apply_plan_to_user(&state, &order.user_id, &order.plan_id).await?;
    create_job(
        &state,
        &order.user_id,
        "payment_received",
        &json!({ "order_id": order.id, "payment_id": payment.id }),
    )
    .await?;
    let paid_order = sqlx::query_as::<_, Order>(
        "SELECT id, user_id, plan_id, amount_cents, status, created_at, updated_at
         FROM orders WHERE id = ?",
    )
    .bind(&order.id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(json!({ "order": paid_order, "payment": payment })))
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

async fn verify_payment_callback_signature(
    state: &AppState,
    provider: &str,
    headers: &HeaderMap,
    body: &[u8],
    fallback_payload: Option<&str>,
) -> Result<(), AppError> {
    let driver = sqlx::query_as::<_, PaymentDriver>(
        "SELECT id, name, driver, config, enabled, created_at
         FROM payment_drivers
         WHERE enabled = 1 AND (driver = ? OR name = ?)
         ORDER BY created_at DESC LIMIT 1",
    )
    .bind(provider)
    .bind(provider)
    .fetch_optional(&state.pool)
    .await?;
    let Some(driver) = driver else {
        return Ok(());
    };
    let config: Value = serde_json::from_str(&driver.config)
        .map_err(|error| AppError::bad_request(format!("invalid payment config: {error}")))?;
    let Some(secret) = payment_signature_secret(&config, &driver.driver) else {
        return Ok(());
    };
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
    state: &AppState,
    provider: &str,
    order: &Order,
) -> Result<String, AppError> {
    let driver = sqlx::query_as::<_, PaymentDriver>(
        "SELECT id, name, driver, config, enabled, created_at
         FROM payment_drivers
         WHERE enabled = 1 AND (driver = ? OR name = ?)
         ORDER BY created_at DESC LIMIT 1",
    )
    .bind(provider)
    .bind(provider)
    .fetch_optional(&state.pool)
    .await?;
    let Some(driver) = driver else {
        return Ok(Uuid::new_v4().to_string());
    };
    let config: Value = serde_json::from_str(&driver.config)
        .map_err(|error| AppError::bad_request(format!("invalid payment config: {error}")))?;
    let Some(checkout_url) = config.get("checkout_url").and_then(Value::as_str) else {
        return Ok(Uuid::new_v4().to_string());
    };
    let client = reqwest::Client::new();
    let response = if driver.driver == "stripe" {
        let secret_key = config
            .get("secret_key")
            .and_then(Value::as_str)
            .ok_or_else(|| AppError::bad_request("stripe secret_key is required"))?;
        client
            .post(checkout_url)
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
    AxumPath(photo_id): AxumPath<String>,
    Query(query): Query<AlbumAccessQuery>,
) -> Result<Json<Value>, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&photo_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    ensure_photo_album_access(&state, &photo, query.password.as_deref()).await?;
    let count = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM likes WHERE photo_id = ?")
        .bind(&photo_id)
        .fetch_one(&state.pool)
        .await?;
    Ok(Json(json!({ "photo_id": photo_id, "count": count })))
}

async fn public_photo(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<AlbumAccessQuery>,
) -> Result<Json<Photo>, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    ensure_photo_album_access(&state, &photo, query.password.as_deref()).await?;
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
    AxumPath(id): AxumPath<String>,
    Query(query): Query<AlbumAccessQuery>,
) -> Result<Response, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    ensure_photo_album_access(&state, &photo, query.password.as_deref()).await?;
    let bytes = state.storage.read(&photo.path).await?;
    Ok(([(header::CONTENT_TYPE, photo.mime)], Bytes::from(bytes)).into_response())
}

async fn public_storage_file(
    State(state): State<AppState>,
    AxumPath(path): AxumPath<String>,
    Query(query): Query<AlbumAccessQuery>,
) -> Result<Response, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE path = ? OR thumbnail_path = ? LIMIT 1",
    )
    .bind(&path)
    .bind(&path)
    .fetch_optional(&state.pool)
    .await?;
    if let Some(photo) = photo {
        ensure_photo_album_access(&state, &photo, query.password.as_deref()).await?;
    }
    let bytes = state.storage.read(&path).await?;
    let mime = match Path::new(&path)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "json" => "application/json",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    };
    Ok(([(header::CONTENT_TYPE, mime)], Bytes::from(bytes)).into_response())
}

async fn public_photo_thumbnail(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<AlbumAccessQuery>,
) -> Result<Response, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    ensure_photo_album_access(&state, &photo, query.password.as_deref()).await?;
    let (path, mime) = match &photo.thumbnail_path {
        Some(path) => (path.as_str(), "image/png".to_string()),
        None => (photo.path.as_str(), photo.mime),
    };
    let bytes = state.storage.read(path).await?;
    Ok(([(header::CONTENT_TYPE, mime)], Bytes::from(bytes)).into_response())
}

async fn list_photo_tags(
    State(state): State<AppState>,
    AxumPath(photo_id): AxumPath<String>,
    Query(query): Query<AlbumAccessQuery>,
) -> Result<Json<Value>, AppError> {
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&photo_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("photo not found"))?;
    ensure_photo_album_access(&state, &photo, query.password.as_deref()).await?;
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
    let bytes = state
        .storage
        .read("upgrades/current.json")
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
    let photos = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE user_id = ?",
    )
    .bind(&id)
    .fetch_all(&state.pool)
    .await?;
    for photo in &photos {
        let _ = state.storage.delete(&photo.path).await;
        if let Some(thumbnail_path) = &photo.thumbnail_path {
            let _ = state.storage.delete(thumbnail_path).await;
        }
    }
    for statement in [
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
            .execute(&state.pool)
            .await?;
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
         VALUES (?, ?, 0, ?)
         ON DUPLICATE KEY UPDATE
           capacity_bytes = VALUES(capacity_bytes),
           updated_at = VALUES(updated_at)"
    } else {
        "INSERT INTO user_capacities (user_id, capacity_bytes, used_bytes, updated_at)
         VALUES (?, ?, 0, ?)
         ON CONFLICT(user_id) DO UPDATE SET
           capacity_bytes = excluded.capacity_bytes,
           updated_at = excluded.updated_at"
    };
    sqlx::query(capacity_sql)
        .bind(&user_id)
        .bind(request.capacity_bytes)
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
    let order = sqlx::query_as::<_, Order>(
        "SELECT id, user_id, plan_id, amount_cents, status, created_at, updated_at
         FROM orders WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("order not found"))?;
    sqlx::query("UPDATE orders SET status = ?, updated_at = ? WHERE id = ?")
        .bind(&request.status)
        .bind(now())
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if request.status == "paid" && order.status != "paid" {
        apply_plan_to_user(&state, &order.user_id, &order.plan_id).await?;
    }
    let updated = sqlx::query_as::<_, Order>(
        "SELECT id, user_id, plan_id, amount_cents, status, created_at, updated_at
         FROM orders WHERE id = ?",
    )
    .bind(&id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(updated))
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
    let task = sqlx::query_as::<_, AiTask>(
        "SELECT id, user_id, photo_id, kind, status, result, created_at, updated_at
         FROM ai_tasks WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("AI task not found"))?;
    sqlx::query(
        "UPDATE ai_tasks
         SET status = 'queued', result = NULL, updated_at = ?
         WHERE id = ?",
    )
    .bind(now())
    .bind(&task.id)
    .execute(&state.pool)
    .await?;
    create_job(
        &state,
        &task.user_id,
        "ai_task",
        &json!({ "task_id": task.id, "photo_id": task.photo_id, "kind": task.kind }),
    )
    .await?;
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
    let task = sqlx::query_as::<_, ScanTask>(
        "SELECT id, user_id, photo_id, status, result, created_at, updated_at
         FROM scan_tasks WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("scan task not found"))?;
    sqlx::query(
        "UPDATE scan_tasks
         SET status = 'queued', result = NULL, updated_at = ?
         WHERE id = ?",
    )
    .bind(now())
    .bind(&task.id)
    .execute(&state.pool)
    .await?;
    create_job(
        &state,
        &task.user_id,
        "scan_photo",
        &json!({ "task_id": task.id, "photo_id": task.photo_id }),
    )
    .await?;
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
        "SELECT id, user_id, format, status, file_path, created_at, updated_at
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
        "SELECT id, user_id, format, status, file_path, created_at, updated_at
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
    let export = sqlx::query_as::<_, PhotoExport>(
        "SELECT id, user_id, format, status, file_path, created_at, updated_at
         FROM photo_exports WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("export not found"))?;
    sqlx::query(
        "UPDATE photo_exports
         SET status = 'queued', file_path = NULL, updated_at = ?
         WHERE id = ?",
    )
    .bind(now())
    .bind(&export.id)
    .execute(&state.pool)
    .await?;
    create_job(
        &state,
        &export.user_id,
        "photo_export",
        &json!({ "export_id": export.id, "format": export.format }),
    )
    .await?;
    let updated = sqlx::query_as::<_, PhotoExport>(
        "SELECT id, user_id, format, status, file_path, created_at, updated_at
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
    let export = sqlx::query_as::<_, PhotoExport>(
        "SELECT id, user_id, format, status, file_path, created_at, updated_at
         FROM photo_exports WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("export not found"))?;
    if let Some(file_path) = &export.file_path {
        let _ = state.storage.delete(file_path).await;
    }
    sqlx::query("DELETE FROM photo_exports WHERE id = ?")
        .bind(&export.id)
        .execute(&state.pool)
        .await?;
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
    sqlx::query("UPDATE jobs SET status = 'queued', updated_at = ? WHERE id = ?")
        .bind(now())
        .bind(&job.id)
        .execute(&state.pool)
        .await?;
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
            .execute(&state.pool)
            .await?;
    }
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
                "content-type,x-csrf-token",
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
