use sqlx::AnyPool;
use std::time::Duration;

const MAX_ATTEMPTS: u32 = 40;
const RETRY_DELAY: Duration = Duration::from_millis(250);

pub async fn run(pool: &AnyPool, mysql: bool) -> Result<(), sqlx::Error> {
    for attempt in 1..=MAX_ATTEMPTS {
        let result = if mysql {
            sqlx::migrate!("./migrations_mysql").run(pool).await
        } else {
            sqlx::migrate!("./migrations").run(pool).await
        };
        match result {
            Ok(()) => return Ok(()),
            Err(error) if attempt < MAX_ATTEMPTS => {
                tracing::warn!(%error, attempt, "database migration failed; retrying");
                tokio::time::sleep(RETRY_DELAY).await;
            }
            Err(error) => return Err(error.into()),
        }
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::run;
    use sqlx::any::{install_default_drivers, AnyPoolOptions};

    #[tokio::test]
    async fn concurrent_sqlite_migrations_converge() {
        install_default_drivers();
        let path =
            std::env::temp_dir().join(format!("oneimg-migration-{}.db", uuid::Uuid::new_v4()));
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap();
        let url = format!("sqlite://{}", path.display());
        let first = AnyPoolOptions::new()
            .max_connections(4)
            .connect(&url)
            .await
            .unwrap();
        let second = AnyPoolOptions::new()
            .max_connections(4)
            .connect(&url)
            .await
            .unwrap();
        let (first_result, second_result) = tokio::join!(run(&first, false), run(&second, false));
        first_result.unwrap();
        second_result.unwrap();
        first.close().await;
        second.close().await;
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
    }
}
