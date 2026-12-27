use crate::config::Config;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct LicenseStatus {
    pub brand: String,
    pub mode: String,
    pub valid: bool,
    pub version: String,
    pub update_channel: String,
}

pub fn status(config: &Config) -> LicenseStatus {
    LicenseStatus {
        brand: config.brand.clone(),
        mode: config.license_mode.clone(),
        valid: true,
        version: config.version.clone(),
        update_channel: if config.license_mode == "local" {
            "local".to_string()
        } else {
            "remote".to_string()
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn local_license_is_always_valid() {
        let config = Config {
            bind_addr: "127.0.0.1:0".to_string(),
            database_url: "sqlite::memory:".to_string(),
            redis_url: None,
            upload_dir: PathBuf::from("data/uploads"),
            public_base_url: "http://localhost".to_string(),
            cors_origins: vec!["http://localhost:3000".to_string()],
            trusted_proxies: Vec::new(),
            album_grant_ttl_seconds: 900,
            rate_limit_per_minute: 600,
            license_mode: "local".to_string(),
            version: crate::config::APP_VERSION.to_string(),
            brand: "OneimgPro".to_string(),
        };
        let result = status(&config);
        assert!(result.valid);
        assert_eq!(result.version, crate::config::APP_VERSION);
        assert_eq!(result.update_channel, "local");
    }
}
