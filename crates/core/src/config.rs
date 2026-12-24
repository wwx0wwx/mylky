use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Config {
    pub bind_addr: String,
    pub database_url: String,
    pub redis_url: Option<String>,
    pub upload_dir: PathBuf,
    pub public_base_url: String,
    pub license_mode: String,
    pub version: String,
    pub brand: String,
}

impl Config {
    pub fn from_env() -> Self {
        dotenvy::dotenv().ok();
        Self {
            bind_addr: std::env::var("ONEIMG_BIND_ADDR")
                .unwrap_or_else(|_| "127.0.0.1:18090".to_string()),
            database_url: std::env::var("ONEIMG_DATABASE_URL")
                .unwrap_or_else(|_| "sqlite://data/oneimg.db".to_string()),
            redis_url: std::env::var("ONEIMG_REDIS_URL")
                .ok()
                .filter(|value| !value.trim().is_empty()),
            upload_dir: std::env::var("ONEIMG_UPLOAD_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|_| PathBuf::from("data/uploads")),
            public_base_url: std::env::var("ONEIMG_PUBLIC_BASE_URL")
                .unwrap_or_else(|_| "http://127.0.0.1:18090".to_string()),
            license_mode: std::env::var("ONEIMG_LICENSE_MODE")
                .unwrap_or_else(|_| "local".to_string()),
            version: std::env::var("ONEIMG_VERSION").unwrap_or_else(|_| "2.5.2".to_string()),
            brand: std::env::var("ONEIMG_BRAND").unwrap_or_else(|_| "OneimgPro".to_string()),
        }
    }
}
