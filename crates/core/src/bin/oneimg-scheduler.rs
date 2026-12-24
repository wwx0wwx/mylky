use chrono::{Duration, SecondsFormat, Utc};
use oneimg_core::config::Config;
use sqlx::any::{install_default_drivers, AnyPoolOptions};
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
    let pool = AnyPoolOptions::new()
        .max_connections(4)
        .connect(&config.database_url)
        .await?;
    if is_mysql {
        sqlx::migrate!("./migrations_mysql").run(&pool).await?;
    } else {
        sqlx::migrate!("./migrations").run(&pool).await?;
    }

    loop {
        if let Err(error) = tick(&pool).await {
            tracing::error!(%error, "scheduler tick failed");
        }
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
    }
}

async fn tick(pool: &sqlx::AnyPool) -> Result<(), sqlx::Error> {
    let current = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
    let stale_jobs = (Utc::now() - Duration::days(30)).to_rfc3339_opts(SecondsFormat::Secs, true);
    let expired_codes = (Utc::now() - Duration::days(1)).to_rfc3339_opts(SecondsFormat::Secs, true);

    let shares = sqlx::query("DELETE FROM shares WHERE expires_at IS NOT NULL AND expires_at < ?")
        .bind(&current)
        .execute(pool)
        .await?
        .rows_affected();
    let codes = sqlx::query("DELETE FROM verification_codes WHERE expires_at < ?")
        .bind(&expired_codes)
        .execute(pool)
        .await?
        .rows_affected();
    let jobs = sqlx::query(
        "DELETE FROM jobs
         WHERE status IN ('completed', 'failed') AND updated_at < ?",
    )
    .bind(&stale_jobs)
    .execute(pool)
    .await?
    .rows_affected();
    tracing::info!(shares, codes, jobs, "scheduler cleanup completed");
    Ok(())
}
