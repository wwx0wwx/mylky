use serde::{Deserialize, Serialize};
use sqlx::FromRow;

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct User {
    pub id: String,
    pub email: String,
    pub name: String,
    pub role: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Photo {
    pub id: String,
    pub user_id: String,
    pub album_id: Option<String>,
    pub filename: String,
    pub path: String,
    pub thumbnail_path: Option<String>,
    pub mime: String,
    pub size: i64,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct PhotoTrash {
    pub id: String,
    pub user_id: String,
    pub album_id: Option<String>,
    pub filename: String,
    pub path: String,
    pub thumbnail_path: Option<String>,
    pub mime: String,
    pub size: i64,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub created_at: String,
    pub deleted_at: String,
    pub deleted_by: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Album {
    pub id: String,
    pub user_id: String,
    pub name: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Share {
    pub id: String,
    pub photo_id: String,
    pub token: String,
    pub expires_at: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Job {
    pub id: String,
    pub user_id: Option<String>,
    pub kind: String,
    pub status: String,
    pub payload: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct AiTask {
    pub id: String,
    pub user_id: String,
    pub photo_id: String,
    pub kind: String,
    pub status: String,
    pub result: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct PhotoExport {
    pub id: String,
    pub user_id: String,
    pub format: String,
    pub status: String,
    pub file_path: Option<String>,
    pub error: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Theme {
    pub id: String,
    pub name: String,
    pub version: String,
    pub enabled: i64,
    pub config: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Plan {
    pub id: String,
    pub name: String,
    pub price_cents: i64,
    pub capacity_bytes: i64,
    pub duration_days: i64,
    pub enabled: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Order {
    pub id: String,
    pub user_id: String,
    pub plan_id: String,
    pub amount_cents: i64,
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct OrderPayment {
    pub id: String,
    pub order_id: String,
    pub provider: String,
    pub transaction_id: String,
    pub amount_cents: i64,
    pub status: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Notice {
    pub id: String,
    pub title: String,
    pub content: String,
    pub enabled: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Page {
    pub id: String,
    pub slug: String,
    pub title: String,
    pub content: String,
    pub enabled: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Feedback {
    pub id: String,
    pub user_id: String,
    pub content: String,
    pub status: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Ticket {
    pub id: String,
    pub user_id: String,
    pub subject: String,
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct TicketReply {
    pub id: String,
    pub ticket_id: String,
    pub user_id: String,
    pub content: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Report {
    pub id: String,
    pub user_id: String,
    pub photo_id: String,
    pub reason: String,
    pub status: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Notification {
    pub id: String,
    pub user_id: String,
    pub title: String,
    pub body: String,
    pub read_at: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct StorageDriver {
    pub id: String,
    pub name: String,
    pub driver: String,
    pub config: String,
    pub enabled: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct AiDriver {
    pub id: String,
    pub name: String,
    pub driver: String,
    pub config: String,
    pub enabled: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct PaymentDriver {
    pub id: String,
    pub name: String,
    pub driver: String,
    pub config: String,
    pub enabled: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct MailDriver {
    pub id: String,
    pub name: String,
    pub driver: String,
    pub config: String,
    pub enabled: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct SmsDriver {
    pub id: String,
    pub name: String,
    pub driver: String,
    pub config: String,
    pub enabled: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct ScanDriver {
    pub id: String,
    pub name: String,
    pub driver: String,
    pub config: String,
    pub enabled: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Group {
    pub id: String,
    pub name: String,
    pub permissions: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct UserCapacity {
    pub user_id: String,
    pub capacity_bytes: i64,
    pub used_bytes: i64,
    pub expires_at: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Deserialize)]
pub struct RegisterRequest {
    pub email: String,
    pub password: String,
    pub name: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
}

#[derive(Debug, Deserialize)]
pub struct InstallRequest {
    pub email: String,
    pub password: String,
    pub name: Option<String>,
    pub site_name: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct AlbumRequest {
    pub name: String,
}

#[derive(Debug, Deserialize)]
pub struct AlbumUpdateRequest {
    pub name: String,
}

#[derive(Debug, Deserialize)]
pub struct AlbumPasswordRequest {
    pub password: String,
}

#[derive(Debug, Deserialize)]
pub struct AlbumPhotosRequest {
    pub photo_ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct AlbumTagsRequest {
    pub tag_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AlbumGrantResponse {
    pub token: String,
    pub expires_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AlbumUnlockResponse {
    pub album_id: String,
    pub unlocked: bool,
    pub grant: AlbumGrantResponse,
}

#[derive(Debug, Deserialize)]
pub struct PhotoIdsRequest {
    pub photo_ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct ReasonRequest {
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct OAuthProvider {
    pub id: String,
    pub name: String,
    pub driver: String,
    pub config: String,
    pub enabled: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct OAuthBind {
    pub id: String,
    pub user_id: String,
    pub provider_id: String,
    pub openid: String,
    pub name: Option<String>,
    pub email: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Deserialize)]
pub struct OAuthBindRequest {
    pub openid: String,
    pub name: Option<String>,
    pub email: Option<String>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct UserSettings {
    pub user_id: String,
    pub background: Option<String>,
    pub language: Option<String>,
    pub theme: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Deserialize)]
pub struct UserSettingRequest {
    pub background: Option<String>,
    pub language: Option<String>,
    pub theme: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct PhoneRequest {
    pub phone: String,
}

#[derive(Debug, Deserialize)]
pub struct EmailRequest {
    pub email: String,
}

#[derive(Debug, Deserialize)]
pub struct PhotoUpdateRequest {
    pub filename: Option<String>,
    pub album_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ProcessRequest {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub format: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct PhotoQuery {
    pub page: Option<i64>,
    pub per_page: Option<i64>,
    pub album_id: Option<String>,
    pub tag_id: Option<String>,
    pub search: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct ExploreQuery {
    pub page: Option<i64>,
    pub per_page: Option<i64>,
    pub search: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct OrderQuery {
    pub page: Option<i64>,
    pub per_page: Option<i64>,
    pub status: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct JobQuery {
    pub page: Option<i64>,
    pub per_page: Option<i64>,
    pub status: Option<String>,
    pub kind: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ProfileRequest {
    pub name: Option<String>,
    pub email: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct PasswordRequest {
    pub current_password: String,
    pub new_password: String,
}

#[derive(Debug, Deserialize)]
pub struct VerificationCodeRequest {
    pub email: String,
    pub purpose: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ResetPasswordRequest {
    pub email: String,
    pub code: String,
    pub password: String,
}

#[derive(Debug, Deserialize)]
pub struct SmsCodeRequest {
    pub phone: String,
}

#[derive(Debug, Deserialize)]
pub struct GroupRequest {
    pub name: String,
    pub permissions: serde_json::Value,
}

#[derive(Debug, Deserialize)]
pub struct AssignGroupRequest {
    pub group_id: String,
}

#[derive(Debug, Deserialize)]
pub struct CapacityRequest {
    pub capacity_bytes: i64,
}

#[derive(Debug, Deserialize)]
pub struct StatusRequest {
    pub status: String,
}

#[derive(Debug, Deserialize)]
pub struct RoleRequest {
    pub role: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct TokenInfo {
    pub id: String,
    pub expires_at: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Tag {
    pub id: String,
    pub name: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct ScanTask {
    pub id: String,
    pub user_id: String,
    pub photo_id: String,
    pub status: String,
    pub result: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Coupon {
    pub id: String,
    pub code: String,
    pub discount_cents: i64,
    pub enabled: i64,
    pub expires_at: Option<String>,
    pub max_uses: i64,
    pub used_count: i64,
    pub per_user_limit: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct CouponRedemption {
    pub id: String,
    pub coupon_id: String,
    pub user_id: String,
    pub order_id: String,
    pub created_at: String,
}

#[derive(Debug, Deserialize)]
pub struct TagRequest {
    pub name: String,
}

#[derive(Debug, Deserialize)]
pub struct AutoDeleteRequest {
    pub after_seconds: i64,
}

#[derive(Debug, Deserialize)]
pub struct ShareRequest {
    pub photo_id: Option<String>,
    pub ids: Option<Vec<String>>,
    pub r#type: Option<String>,
    pub expires_at: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct AiTaskRequest {
    pub kind: String,
}

#[derive(Debug, Deserialize)]
pub struct ExportRequest {
    pub format: String,
}

#[derive(Debug, Deserialize)]
pub struct ThemeRequest {
    pub name: String,
    pub version: String,
    pub config: serde_json::Value,
}

#[derive(Debug, Deserialize)]
pub struct PlanRequest {
    pub name: String,
    pub price_cents: i64,
    pub capacity_bytes: i64,
    pub duration_days: i64,
}

#[derive(Debug, Deserialize)]
pub struct OrderRequest {
    pub plan_id: String,
    pub coupon_code: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CouponRequest {
    pub code: String,
    pub discount_cents: i64,
    pub expires_at: Option<String>,
    pub max_uses: Option<i64>,
    pub per_user_limit: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct PayRequest {
    pub provider: String,
}

#[derive(Debug, Deserialize)]
pub struct PaymentCallbackRequest {
    pub order_id: String,
    #[serde(default)]
    pub provider: String,
    pub transaction_id: String,
    pub status: Option<String>,
    pub amount_cents: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct ContentRequest {
    pub title: String,
    pub content: String,
}

#[derive(Debug, Deserialize)]
pub struct PageRequest {
    pub slug: String,
    pub title: String,
    pub content: String,
}

#[derive(Debug, Deserialize)]
pub struct TextRequest {
    pub content: String,
}

#[derive(Debug, Deserialize)]
pub struct TicketRequest {
    pub subject: Option<String>,
    pub title: Option<String>,
    pub content: Option<String>,
    pub level: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ReportRequest {
    pub photo_id: String,
    pub reason: String,
}

#[derive(Debug, Deserialize)]
pub struct NotificationRequest {
    pub user_id: Option<String>,
    pub title: String,
    pub body: String,
}

#[derive(Debug, Deserialize)]
pub struct DriverRequest {
    pub name: String,
    pub driver: String,
    pub config: serde_json::Value,
}

#[derive(Debug, Serialize)]
pub struct AuthResponse {
    pub token: String,
    pub user: User,
}
