use oneimg_core::config::Config;
use oneimg_core::{api, rate_limit, state, storage, worker};
use sqlx::any::install_default_drivers;
use state::AppState;
use std::net::SocketAddr;
use std::sync::Arc;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .json()
        .init();

    let config = Config::from_env();
    tokio::fs::create_dir_all(&config.upload_dir).await?;
    let is_mysql = config.database_url.starts_with("mysql://")
        || config.database_url.starts_with("mariadb://");
    if !is_mysql && !config.database_url.contains(":memory:") {
        let path = config.database_url.trim_start_matches("sqlite://");
        let path = path.split('?').next().unwrap_or(path);
        if let Some(parent) = std::path::Path::new(path).parent() {
            if !parent.as_os_str().is_empty() {
                tokio::fs::create_dir_all(parent).await?;
            }
        }
        if !path.is_empty() {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)?;
        }
    }

    install_default_drivers();
    let pool = oneimg_core::db::connect_pool(&config.database_url, 8).await?;
    oneimg_core::migrate::run(&pool, is_mysql).await?;
    let redis = if let Some(url) = &config.redis_url {
        match redis::Client::open(url.as_str()) {
            Ok(client) => match client.get_multiplexed_async_connection().await {
                Ok(connection) => Some(connection),
                Err(error) => {
                    tracing::warn!(%error, "Redis queue unavailable; using database polling");
                    None
                }
            },
            Err(error) => {
                tracing::warn!(%error, "invalid Redis URL; using database polling");
                None
            }
        }
    } else {
        None
    };

    let now = chrono::Utc::now().to_rfc3339();
    let insert_setting = if is_mysql {
        "INSERT IGNORE INTO settings (`key`, value, updated_at) VALUES (?, ?, ?)"
    } else {
        "INSERT OR IGNORE INTO settings (`key`, value, updated_at) VALUES (?, ?, ?)"
    };
    for (key, value) in [
        ("site_name", "OneimgPro".to_string()),
        ("brand", config.brand.clone()),
    ] {
        sqlx::query(insert_setting)
            .bind(key)
            .bind(value)
            .bind(&now)
            .execute(&pool)
            .await?;
    }

    let startup_time = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let interrupted_uploads =
        worker::recover_interrupted_uploads_on_startup(&pool, &startup_time).await?;
    if interrupted_uploads > 0 {
        tracing::warn!(
            interrupted_uploads,
            "queued interrupted uploads for file cleanup and quota recovery"
        );
    }

    let state = AppState {
        pool,
        redis,
        config: Arc::new(config.clone()),
        rate_limiter: Arc::new(rate_limit::RateLimiter::per_minute(
            config.rate_limit_per_minute,
        )),
        storage: storage::Storage::from_config(&config)?,
    };
    worker::spawn(state.clone());
    let app = api::router(state);
    let listener = tokio::net::TcpListener::bind(&config.bind_addr).await?;
    tracing::info!(addr = %config.bind_addr, brand = %config.brand, "OneimgPro core started");
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await?;
    Ok(())
}
