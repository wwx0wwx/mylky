use sqlx::{Any, AnyPool, Transaction};

const SQLITE_BUSY_TIMEOUT_MS: u64 = 15_000;

fn is_sqlite(pool: &AnyPool) -> bool {
    !matches!(
        pool.connect_options().database_url.scheme(),
        "mysql" | "mariadb"
    )
}

pub async fn connect_pool(url: &str, max_connections: u32) -> Result<AnyPool, sqlx::Error> {
    let sqlite = !url.starts_with("mysql://") && !url.starts_with("mariadb://");
    let options = sqlx::any::AnyPoolOptions::new()
        .max_connections(max_connections)
        .after_connect(move |connection, _| {
            Box::pin(async move {
                if sqlite {
                    sqlx::query(&format!("PRAGMA busy_timeout = {SQLITE_BUSY_TIMEOUT_MS}"))
                        .execute(&mut *connection)
                        .await?;
                }
                Ok(())
            })
        });
    let pool = options.connect(url).await?;
    if sqlite {
        let mut attempts = 0;
        loop {
            match sqlx::query_scalar::<_, String>("PRAGMA journal_mode = WAL")
                .fetch_one(&pool)
                .await
            {
                Ok(_) => break,
                Err(error) if attempts < 4 && error.to_string().contains("locked") => {
                    attempts += 1;
                    tokio::time::sleep(std::time::Duration::from_millis(50 * attempts)).await;
                }
                Err(error) => return Err(error),
            }
        }
    }
    Ok(pool)
}

pub async fn begin_write(pool: &AnyPool) -> Result<Transaction<'static, Any>, sqlx::Error> {
    if is_sqlite(pool) {
        pool.begin_with("BEGIN IMMEDIATE").await
    } else {
        pool.begin().await
    }
}

#[cfg(test)]
mod tests {
    use super::begin_write;
    use sqlx::any::{install_default_drivers, AnyPoolOptions};
    use std::time::Duration;

    #[tokio::test]
    async fn sqlite_write_transaction_avoids_read_to_write_upgrade_contention() {
        install_default_drivers();
        let path = std::env::temp_dir().join(format!(
            "oneimg-db-{}.sqlite",
            uuid::Uuid::new_v4().simple()
        ));
        let url = format!("sqlite://{}?mode=rwc", path.display());
        let pool = AnyPoolOptions::new()
            .max_connections(4)
            .connect(&url)
            .await
            .unwrap();
        sqlx::query("CREATE TABLE counters (id INTEGER PRIMARY KEY, value INTEGER NOT NULL)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO counters (id, value) VALUES (1, 1)")
            .execute(&pool)
            .await
            .unwrap();

        let mut writer = begin_write(&pool).await.unwrap();
        let (value,): (i64,) = sqlx::query_as("SELECT value FROM counters WHERE id = 1")
            .fetch_one(&mut *writer)
            .await
            .unwrap();
        assert_eq!(value, 1);

        let competing_pool = pool.clone();
        let competing_write = tokio::spawn(async move {
            sqlx::query("UPDATE counters SET value = value + 10 WHERE id = 1")
                .execute(&competing_pool)
                .await
                .unwrap();
        });
        tokio::time::sleep(Duration::from_millis(100)).await;

        sqlx::query("UPDATE counters SET value = value + 1 WHERE id = 1")
            .execute(&mut *writer)
            .await
            .unwrap();
        writer.commit().await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), competing_write)
            .await
            .unwrap()
            .unwrap();

        let (value,): (i64,) = sqlx::query_as("SELECT value FROM counters WHERE id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(value, 12);
        pool.close().await;
        let _ = std::fs::remove_file(path);
    }
}
