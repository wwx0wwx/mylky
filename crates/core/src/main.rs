mod api;
mod auth;
mod config;
mod error;
mod license;
mod models;
mod state;
mod storage;
mod worker;

use config::Config;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use state::AppState;
use std::str::FromStr;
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
    if let Some(parent) =
        std::path::Path::new(config.database_url.trim_start_matches("sqlite://")).parent()
    {
        if !parent.as_os_str().is_empty() {
            tokio::fs::create_dir_all(parent).await?;
        }
    }

    let options = SqliteConnectOptions::from_str(&config.database_url)?.create_if_missing(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(8)
        .connect_with(options)
        .await?;
    sqlx::migrate!("./migrations").run(&pool).await?;

    let now = chrono::Utc::now().to_rfc3339();
    for (key, value) in [
        ("site_name", "OneimgPro".to_string()),
        ("brand", config.brand.clone()),
    ] {
        sqlx::query(
            "INSERT INTO settings (key, value, updated_at) VALUES (?, ?, ?)
             ON CONFLICT(key) DO NOTHING",
        )
        .bind(key)
        .bind(value)
        .bind(&now)
        .execute(&pool)
        .await?;
    }

    let state = AppState {
        pool,
        config: Arc::new(config.clone()),
        storage: storage::Storage::from_config(&config)?,
    };
    worker::spawn(state.clone());
    let app = api::router(state);
    let listener = tokio::net::TcpListener::bind(&config.bind_addr).await?;
    tracing::info!(addr = %config.bind_addr, brand = %config.brand, "OneimgPro core started");
    axum::serve(listener, app).await?;
    Ok(())
}
