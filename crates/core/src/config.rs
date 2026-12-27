use std::net::IpAddr;
use std::path::PathBuf;

const DEFAULT_CORS_ORIGINS: &str =
    "http://127.0.0.1:3000,http://localhost:3000,http://127.0.0.1:5173,http://localhost:5173";

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug)]
pub struct Config {
    pub bind_addr: String,
    pub database_url: String,
    pub redis_url: Option<String>,
    pub upload_dir: PathBuf,
    pub public_base_url: String,
    pub cors_origins: Vec<String>,
    pub trusted_proxies: Vec<IpAddr>,
    pub album_grant_ttl_seconds: i64,
    pub rate_limit_per_minute: u32,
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
            cors_origins: parse_cors_origins(std::env::var("ONEIMG_CORS_ORIGINS").ok().as_deref()),
            trusted_proxies: parse_trusted_proxies(
                std::env::var("ONEIMG_TRUSTED_PROXIES").ok().as_deref(),
            ),
            album_grant_ttl_seconds: std::env::var("ONEIMG_ALBUM_GRANT_TTL_SECONDS")
                .ok()
                .and_then(|value| value.parse().ok())
                .filter(|value| *value > 0)
                .unwrap_or(900),
            rate_limit_per_minute: std::env::var("ONEIMG_RATE_LIMIT_PER_MINUTE")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(600),
            license_mode: std::env::var("ONEIMG_LICENSE_MODE")
                .unwrap_or_else(|_| "local".to_string()),
            version: std::env::var("ONEIMG_VERSION").unwrap_or_else(|_| APP_VERSION.to_string()),
            brand: std::env::var("ONEIMG_BRAND").unwrap_or_else(|_| "OneimgPro".to_string()),
        }
    }
}

fn parse_trusted_proxies(value: Option<&str>) -> Vec<IpAddr> {
    value
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .filter_map(|value| value.parse().ok())
        .collect()
}

fn parse_cors_origins(value: Option<&str>) -> Vec<String> {
    let configured = value
        .map(|raw| {
            raw.split(',')
                .map(|origin| origin.trim().trim_end_matches('/'))
                .filter(|origin| !origin.is_empty() && *origin != "*")
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let mut origins = if configured.is_empty() {
        DEFAULT_CORS_ORIGINS
            .split(',')
            .map(ToString::to_string)
            .collect::<Vec<_>>()
    } else {
        configured
    };
    origins.dedup();
    origins
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cors_origins_are_trimmed_and_deduplicated() {
        let origins = parse_cors_origins(Some(
            " https://img.example.com/ , https://img.example.com,http://localhost:3000 ",
        ));
        assert_eq!(
            origins,
            vec![
                "https://img.example.com".to_string(),
                "http://localhost:3000".to_string()
            ]
        );
    }

    #[test]
    fn empty_or_wildcard_cors_config_uses_local_defaults() {
        assert_eq!(parse_cors_origins(Some("*")), parse_cors_origins(None));
        assert!(parse_cors_origins(None).contains(&"http://127.0.0.1:3000".to_string()));
    }

    #[test]
    fn trusted_proxies_are_explicit_and_invalid_entries_are_ignored() {
        assert!(parse_trusted_proxies(None).is_empty());
        assert_eq!(
            parse_trusted_proxies(Some("127.0.0.1, bad, ::1")),
            vec![
                "127.0.0.1".parse::<IpAddr>().unwrap(),
                "::1".parse::<IpAddr>().unwrap()
            ]
        );
    }
}
