use chrono::{Duration, SecondsFormat, Utc};
use oneimg_core::config::Config;
use sqlx::any::install_default_drivers;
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
    let pool = oneimg_core::db::connect_pool(&config.database_url, 4).await?;
    oneimg_core::migrate::run(&pool, is_mysql).await?;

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

    let recovered = oneimg_core::worker::recover_expired_leases(pool).await?;
    let uploads = oneimg_core::worker::recover_upload_intents(pool)
        .await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
    oneimg_core::worker::reconcile_capacities(pool, &current).await?;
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
    let album_grants = cleanup_expired_album_grants(pool, &current).await?;
    let jobs = oneimg_core::worker::delete_terminal_jobs_before(pool, &stale_jobs).await?;
    tracing::info!(
        shares,
        codes,
        album_grants,
        jobs,
        recovered,
        uploads,
        "scheduler cleanup completed"
    );
    Ok(())
}

async fn cleanup_expired_album_grants(
    pool: &sqlx::AnyPool,
    current: &str,
) -> Result<u64, sqlx::Error> {
    Ok(
        sqlx::query("DELETE FROM album_grants WHERE expires_at <= ?")
            .bind(current)
            .execute(pool)
            .await?
            .rows_affected(),
    )
}

#[cfg(test)]
mod tests {
    use super::cleanup_expired_album_grants;
    use sqlx::any::{install_default_drivers, AnyPoolOptions};

    #[tokio::test]
    async fn removes_only_grants_expired_at_the_supplied_timestamp() {
        install_default_drivers();
        let pool = AnyPoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE album_grants (
                token_hash TEXT PRIMARY KEY NOT NULL,
                album_id TEXT NOT NULL,
                expires_at TEXT NOT NULL,
                created_at TEXT NOT NULL
            )",
        )
        .execute(&pool)
        .await
        .unwrap();
        for (token, expires_at) in [
            ("expired", "2025-12-31T23:59:59Z"),
            ("boundary", "2026-01-01T00:00:00Z"),
            ("future", "2026-01-01T00:00:01Z"),
        ] {
            sqlx::query(
                "INSERT INTO album_grants (token_hash, album_id, expires_at, created_at)
                 VALUES (?, 'album-1', ?, '2025-12-31T23:00:00Z')",
            )
            .bind(token)
            .bind(expires_at)
            .execute(&pool)
            .await
            .unwrap();
        }

        let removed = cleanup_expired_album_grants(&pool, "2026-01-01T00:00:00Z")
            .await
            .unwrap();
        assert_eq!(removed, 2);
        let remaining = sqlx::query_scalar::<_, String>("SELECT token_hash FROM album_grants")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(remaining, "future");
        assert_eq!(
            cleanup_expired_album_grants(&pool, "2026-01-01T00:00:00Z")
                .await
                .unwrap(),
            0
        );
    }
}
