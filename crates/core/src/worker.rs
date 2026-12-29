use crate::config::APP_VERSION;
use crate::error::AppError;
use crate::models::{AiDriver, AiTask, Photo, PhotoTrash, ScanDriver};
use crate::state::AppState;
use crate::storage::Storage;
use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat, Utc};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{Any, AnyPool, FromRow, Row, Transaction};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::future::Future;
use std::io::{Seek, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::Duration;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const WORKER_CONCURRENCY: usize = 4;
const POLL_INTERVAL: Duration = Duration::from_secs(1);
const LEASE_DURATION_SECS: i64 = 30;
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);
const CLEANUP_INTERVAL: Duration = Duration::from_secs(2);
const CLEANUP_LEASE_SECS: i64 = 30;
const CLEANUP_MAX_BACKOFF_SECS: i64 = 300;
const MAX_HEARTBEAT_FAILURES: u8 = 2;
const MAX_TRANSIENT_DATABASE_RETRIES: u8 = 3;
const REMOTE_IO_TIMEOUT: Duration = Duration::from_secs(30);
const ZIP_WRITER_CHANNEL_CAPACITY: usize = 1;

#[derive(Debug, FromRow)]
struct ExportRow {
    id: String,
    user_id: String,
    status: String,
}

#[derive(Debug, FromRow)]
struct UploadIntentRow {
    photo_id: String,
    user_id: String,
    original_path: String,
    thumbnail_path: Option<String>,
    size: i64,
    expires_at: String,
}

struct TempExport {
    path: PathBuf,
}

impl TempExport {
    fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempExport {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[derive(Debug, FromRow)]
struct ClaimedJob {
    id: String,
    kind: String,
    payload: String,
    lease_owner: String,
    generation: i64,
}

#[derive(Debug, FromRow)]
struct WorkerJobRow {
    id: String,
    kind: String,
    payload: String,
    created_at: String,
    run_at: Option<String>,
    lease_owner: Option<String>,
    lease_expires_at: Option<String>,
    generation: i64,
}

#[derive(Debug, FromRow)]
struct CleanupRow {
    id: String,
    job_id: String,
    generation: i64,
    photo_id: Option<String>,
    object_path: String,
    attempts: i64,
    next_attempt_at: String,
}

#[derive(Debug, FromRow)]
struct UpgradeCurrentRow {
    object_path: String,
    job_id: String,
    generation: i64,
    job_created_at: String,
}

struct RemoteZipEntry {
    name: String,
    bytes: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dialect {
    Sqlite,
    MySql,
}

fn dialect(pool: &AnyPool) -> Dialect {
    match pool.connect_options().database_url.scheme() {
        "mysql" | "mariadb" => Dialect::MySql,
        _ => Dialect::Sqlite,
    }
}

pub fn spawn(state: AppState) {
    // Repair historical completions separately from normal queue polling.
    // Run once at startup and periodically for late or imported records.
    let repair_pool = state.pool.clone();
    tokio::spawn(async move {
        loop {
            if let Err(error) = requeue_missed_auto_deletes(&repair_pool, &now()).await {
                tracing::error!(%error, "missed auto-delete recovery failed");
            }
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
    });
    let cleanup_state = state.clone();
    tokio::spawn(async move {
        let mut orphan_scan_due = tokio::time::Instant::now();
        loop {
            let current = now();
            if let Err(error) = recover_upload_intents_at(&cleanup_state.pool, &current).await {
                tracing::error!(%error, "upload intent recovery failed");
            }
            if let Err(error) = reconcile_capacities(&cleanup_state.pool, &current).await {
                tracing::error!(%error, "capacity reconciliation failed");
            }
            if tokio::time::Instant::now() >= orphan_scan_due
                && std::env::var("ONEIMG_STORAGE_DRIVER").unwrap_or_else(|_| "local".to_string())
                    == "local"
            {
                match cleanup_orphan_objects_at(
                    &cleanup_state.pool,
                    &cleanup_state.storage,
                    &cleanup_state.config.upload_dir,
                    &current,
                    86_400,
                )
                .await
                {
                    Ok(paths) if !paths.is_empty() => {
                        tracing::info!(
                            removed = paths.len(),
                            "removed unreferenced upload objects"
                        );
                    }
                    Ok(_) => {}
                    Err(error) => tracing::error!(%error, "orphan upload cleanup failed"),
                }
                orphan_scan_due = tokio::time::Instant::now() + Duration::from_secs(300);
            }
            if let Err(error) =
                process_object_cleanup(&cleanup_state.pool, &cleanup_state.storage).await
            {
                tracing::error!(%error, "worker object cleanup failed");
            }
            tokio::time::sleep(CLEANUP_INTERVAL).await;
        }
    });
    for worker_id in 0..WORKER_CONCURRENCY {
        let state = state.clone();
        tokio::spawn(async move {
            loop {
                match tick(&state).await {
                    Ok(true) => {}
                    Ok(false) => tokio::time::sleep(POLL_INTERVAL).await,
                    Err(error) => {
                        tracing::error!(%error, worker_id = worker_id, "worker tick failed");
                        tokio::time::sleep(POLL_INTERVAL).await;
                    }
                }
            }
        });
    }
}

pub async fn cleanup_orphan_objects_at(
    pool: &AnyPool,
    storage: &Storage,
    upload_dir: &Path,
    current: &str,
    grace_seconds: i64,
) -> Result<Vec<String>, AppError> {
    let current_time = parse_timestamp(current)
        .ok_or_else(|| AppError::internal("invalid orphan cleanup timestamp"))?;
    let cutoff = current_time - chrono::Duration::seconds(grace_seconds.max(0));
    let rows = sqlx::query(
        "SELECT path FROM photos
         UNION ALL
         SELECT thumbnail_path FROM photos WHERE thumbnail_path IS NOT NULL
         UNION ALL
         SELECT path FROM photo_trash
         UNION ALL
         SELECT thumbnail_path FROM photo_trash WHERE thumbnail_path IS NOT NULL
         UNION ALL
         SELECT original_path FROM upload_intents
         UNION ALL
         SELECT thumbnail_path FROM upload_intents WHERE thumbnail_path IS NOT NULL
         UNION ALL
         SELECT file_path FROM photo_exports WHERE file_path IS NOT NULL
         UNION ALL
         SELECT object_path FROM upgrade_current",
    )
    .fetch_all(pool)
    .await?;
    let mysql = dialect(pool) == Dialect::MySql;
    let mut referenced = HashSet::with_capacity(rows.len());
    for row in rows {
        let path = if mysql {
            decode_referenced_blob(row.try_get::<Vec<u8>, _>(0)?)?
        } else {
            row.try_get::<String, _>(0)?
        };
        referenced.insert(path);
    }

    let root = upload_dir.to_path_buf();
    let candidates = tokio::task::spawn_blocking(move || {
        let mut stack = vec![root.clone()];
        let mut candidates = Vec::new();
        while let Some(directory) = stack.pop() {
            let entries = match std::fs::read_dir(&directory) {
                Ok(entries) => entries,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            for entry in entries {
                let entry = entry?;
                let file_type = entry.file_type()?;
                if file_type.is_symlink() {
                    continue;
                }
                if file_type.is_dir() {
                    stack.push(entry.path());
                    continue;
                }
                if !file_type.is_file() {
                    continue;
                }
                let modified = entry
                    .metadata()?
                    .modified()?
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()
                    .and_then(|duration| {
                        chrono::DateTime::from_timestamp(
                            duration.as_secs() as i64,
                            duration.subsec_nanos(),
                        )
                    });
                let Some(modified) = modified else {
                    continue;
                };
                if modified >= cutoff {
                    continue;
                }
                let relative = entry
                    .path()
                    .strip_prefix(&root)
                    .ok()
                    .and_then(|path| path.to_str())
                    .map(|path| path.replace(std::path::MAIN_SEPARATOR, "/"));
                if let Some(relative) = relative {
                    candidates.push(relative);
                }
            }
        }
        Ok::<_, std::io::Error>(candidates)
    })
    .await
    .map_err(|error| AppError::internal(error.to_string()))?
    .map_err(AppError::from)?;

    let mut removed = Vec::new();
    for path in candidates {
        if referenced.contains(&path) {
            continue;
        }
        match storage.delete(&path).await {
            Ok(()) => removed.push(path),
            Err(error) if object_is_missing(&error) => removed.push(path),
            Err(error) => {
                tracing::warn!(%error, %path, "orphan upload cleanup will be retried");
            }
        }
    }
    removed.sort();
    Ok(removed)
}

fn decode_referenced_blob(path: Vec<u8>) -> Result<String, AppError> {
    String::from_utf8(path)
        .map_err(|error| AppError::internal(format!("object path is not valid UTF-8: {error}")))
}

pub async fn recover_upload_intents(pool: &AnyPool) -> Result<u64, AppError> {
    recover_upload_intents_at(pool, &now()).await
}

pub async fn recover_upload_intents_at(pool: &AnyPool, current: &str) -> Result<u64, AppError> {
    recover_upload_intents_inner(pool, current, true).await
}

pub async fn recover_interrupted_uploads_on_startup(
    pool: &AnyPool,
    current: &str,
) -> Result<u64, AppError> {
    recover_upload_intents_inner(pool, current, false).await
}

async fn recover_upload_intents_inner(
    pool: &AnyPool,
    current: &str,
    require_expiry: bool,
) -> Result<u64, AppError> {
    let candidates = if require_expiry {
        sqlx::query_as::<_, UploadIntentRow>(
            "SELECT photo_id, user_id, original_path, thumbnail_path, size, expires_at
             FROM upload_intents WHERE expires_at <= ?",
        )
        .bind(current)
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query_as::<_, UploadIntentRow>(
            "SELECT photo_id, user_id, original_path, thumbnail_path, size, expires_at
             FROM upload_intents",
        )
        .fetch_all(pool)
        .await?
    };
    let db_dialect = dialect(pool);
    let mut recovered = 0;
    for candidate in candidates {
        let mut transaction = crate::db::begin_write(pool).await?;
        let select_sql = if db_dialect == Dialect::MySql {
            "SELECT photo_id, user_id, original_path, thumbnail_path, size, expires_at
             FROM upload_intents WHERE photo_id = ? FOR UPDATE"
        } else {
            "SELECT photo_id, user_id, original_path, thumbnail_path, size, expires_at
             FROM upload_intents WHERE photo_id = ?"
        };
        let intent = sqlx::query_as::<_, UploadIntentRow>(select_sql)
            .bind(&candidate.photo_id)
            .fetch_optional(&mut *transaction)
            .await?;
        let Some(intent) = intent else {
            transaction.rollback().await?;
            continue;
        };
        if require_expiry
            && parse_timestamp(&intent.expires_at)
                .zip(parse_timestamp(current))
                .map(|(expires_at, current_time)| expires_at > current_time)
                .unwrap_or(true)
        {
            transaction.rollback().await?;
            continue;
        }
        sqlx::query("DELETE FROM upload_intents WHERE photo_id = ?")
            .bind(&intent.photo_id)
            .execute(&mut *transaction)
            .await?;
        let capacity_sql = if db_dialect == Dialect::MySql {
            "UPDATE user_capacities
             SET used_bytes = GREATEST(used_bytes - ?, 0), updated_at = ?
             WHERE user_id = ?"
        } else {
            "UPDATE user_capacities
             SET used_bytes = MAX(used_bytes - ?, 0), updated_at = ?
             WHERE user_id = ?"
        };
        sqlx::query(capacity_sql)
            .bind(intent.size)
            .bind(current)
            .bind(&intent.user_id)
            .execute(&mut *transaction)
            .await?;
        insert_cleanup_record(
            &mut transaction,
            db_dialect,
            &format!("upload-intent:{}", intent.photo_id),
            0,
            None,
            &intent.original_path,
            current,
        )
        .await?;
        if let Some(path) = intent
            .thumbnail_path
            .as_deref()
            .filter(|path| *path != intent.original_path)
        {
            insert_cleanup_record(
                &mut transaction,
                db_dialect,
                &format!("upload-intent:{}", intent.photo_id),
                0,
                None,
                path,
                current,
            )
            .await?;
        }
        transaction.commit().await?;
        recovered += 1;
    }
    Ok(recovered)
}

pub async fn reconcile_capacities(pool: &AnyPool, current: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE user_capacities
         SET used_bytes =
             (SELECT COALESCE(SUM(size), 0) FROM photos
              WHERE photos.user_id = user_capacities.user_id)
           + (SELECT COALESCE(SUM(size), 0) FROM photo_trash
              WHERE photo_trash.user_id = user_capacities.user_id)
           + (SELECT COALESCE(SUM(size), 0) FROM upload_intents
              WHERE upload_intents.user_id = user_capacities.user_id),
             updated_at = ?",
    )
    .bind(current)
    .execute(pool)
    .await?;
    Ok(())
}

async fn tick(state: &AppState) -> Result<bool, AppError> {
    let current = now();
    recover_expired_leases_at(&state.pool, &current).await?;
    prepare_scheduled_jobs(&state.pool).await?;
    let owner = uuid::Uuid::new_v4().to_string();
    let lease_expires_at = lease_expiration_at(&current);
    let Some(job) = claim_due_job(&state.pool, &owner, &current, &lease_expires_at).await? else {
        return Ok(false);
    };
    run_claimed_job(state, job).await?;
    Ok(true)
}

async fn run_claimed_job(state: &AppState, job: ClaimedJob) -> Result<(), AppError> {
    let result = drive_with_database_retries(|| execute_job(state, &job), &state.pool, &job).await;
    let Some(result) = result else {
        return Ok(());
    };
    let status = if result.is_ok() {
        "completed"
    } else {
        "failed"
    };
    let current = now();
    let finalized = if let Some(message) = result.as_ref().err().map(ToString::to_string) {
        if job.kind == "photo_export" {
            finalize_failed_export_at(&state.pool, &job, &message, &current).await?
        } else {
            finalize_job_at(
                &state.pool,
                &job.id,
                &job.lease_owner,
                job.generation,
                status,
                &current,
            )
            .await?
        }
    } else {
        finalize_job_at(
            &state.pool,
            &job.id,
            &job.lease_owner,
            job.generation,
            status,
            &current,
        )
        .await?
    };
    if !finalized {
        tracing::warn!(job_id = %job.id, "worker lease lost before job completion");
        return Ok(());
    }
    result
}

async fn finalize_failed_export_at(
    pool: &AnyPool,
    job: &ClaimedJob,
    message: &str,
    current: &str,
) -> Result<bool, sqlx::Error> {
    let payload: Value = serde_json::from_str(&job.payload).unwrap_or(Value::Null);
    let export_id = payload.get("export_id").and_then(Value::as_str);
    let mut transaction = crate::db::begin_write(pool).await?;
    let select_sql = if dialect(pool) == Dialect::MySql {
        "SELECT lease_expires_at FROM jobs
         WHERE id = ? AND status = 'running' AND lease_owner = ? AND generation = ?
         FOR UPDATE"
    } else {
        "SELECT lease_expires_at FROM jobs
         WHERE id = ? AND status = 'running' AND lease_owner = ? AND generation = ?"
    };
    let expiry = sqlx::query_scalar::<_, Option<String>>(select_sql)
        .bind(&job.id)
        .bind(&job.lease_owner)
        .bind(job.generation)
        .fetch_optional(&mut *transaction)
        .await?;
    let Some(Some(expiry)) = expiry else {
        transaction.rollback().await?;
        return Ok(false);
    };
    if parse_timestamp(&expiry)
        .zip(parse_timestamp(current))
        .map(|(expires_at, current_time)| expires_at <= current_time)
        .unwrap_or(true)
    {
        transaction.rollback().await?;
        return Ok(false);
    }
    if let Some(export_id) = export_id {
        sqlx::query(
            "UPDATE photo_exports
             SET status = 'failed', file_path = NULL, error = ?, updated_at = ?
             WHERE id = ? AND status <> 'completed'
               AND EXISTS (
                   SELECT 1 FROM jobs
                   WHERE jobs.id = ? AND jobs.status = 'running'
                     AND jobs.lease_owner = ? AND jobs.generation = ?
               )",
        )
        .bind(message)
        .bind(current)
        .bind(export_id)
        .bind(&job.id)
        .bind(&job.lease_owner)
        .bind(job.generation)
        .execute(&mut *transaction)
        .await?;
    }
    let updated = sqlx::query(
        "UPDATE jobs
         SET status = 'failed', lease_owner = NULL, lease_expires_at = NULL, updated_at = ?
         WHERE id = ? AND status = 'running' AND lease_owner = ? AND generation = ?
           AND lease_expires_at = ?",
    )
    .bind(current)
    .bind(&job.id)
    .bind(&job.lease_owner)
    .bind(job.generation)
    .bind(&expiry)
    .execute(&mut *transaction)
    .await?;
    if updated.rows_affected() != 1 {
        transaction.rollback().await?;
        return Ok(false);
    }
    transaction.commit().await?;
    Ok(true)
}

async fn drive_with_database_retries<F, Fut, T>(
    mut operation: F,
    pool: &AnyPool,
    job: &ClaimedJob,
) -> Option<Result<T, AppError>>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, AppError>>,
{
    let mut retries = 0;
    loop {
        match drive_with_heartbeat(operation(), pool, job, HEARTBEAT_INTERVAL).await {
            Some(Err(error))
                if error.is_transient_database_error()
                    && retries < MAX_TRANSIENT_DATABASE_RETRIES =>
            {
                retries += 1;
                tracing::warn!(
                    %error,
                    job_id = %job.id,
                    retry = retries,
                    "worker job hit a transient database lock; retrying"
                );
                tokio::time::sleep(Duration::from_millis(100 * u64::from(retries))).await;
            }
            result => return result,
        }
    }
}

async fn drive_with_heartbeat<F>(
    execution: F,
    pool: &AnyPool,
    job: &ClaimedJob,
    heartbeat_interval: Duration,
) -> Option<F::Output>
where
    F: std::future::Future,
{
    tokio::pin!(execution);
    let mut heartbeat = tokio::time::interval(heartbeat_interval);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    heartbeat.tick().await;
    let mut heartbeat_failures = 0;
    loop {
        tokio::select! {
            result = &mut execution => return Some(result),
            _ = heartbeat.tick() => {
                let current = now();
                let expires_at = lease_expiration_at(&current);
                match heartbeat_lease_at(
                    pool,
                    &job.id,
                    &job.lease_owner,
                    job.generation,
                    &current,
                    &expires_at,
                ).await {
                    Ok(true) => heartbeat_failures = 0,
                    Ok(false) => {
                        tracing::warn!(job_id = %job.id, "worker lease lost during heartbeat");
                        return None;
                    }
                    Err(error) => {
                        heartbeat_failures += 1;
                        tracing::warn!(%error, job_id = %job.id, "worker lease heartbeat failed");
                        if heartbeat_failures >= MAX_HEARTBEAT_FAILURES {
                            return None;
                        }
                    }
                }
            }
        }
    }
}

async fn execute_job(state: &AppState, job: &ClaimedJob) -> Result<(), AppError> {
    match job.kind.as_str() {
        "ai_task" => complete_ai_task(state, job).await,
        "photo_export" => complete_photo_export(state, job).await,
        "upgrade_download" => complete_upgrade_download(state, job).await,
        "auto_delete_photo" => complete_auto_delete(state, job).await,
        "scan_photo" => complete_scan_task(state, job).await,
        _ => Ok(()),
    }
}

async fn prepare_scheduled_jobs(pool: &AnyPool) -> Result<(), sqlx::Error> {
    let current = now();
    let rows = sqlx::query_as::<_, WorkerJobRow>(
        "SELECT id, kind, payload, created_at, run_at, lease_owner, lease_expires_at, generation
         FROM jobs WHERE status = 'queued'",
    )
    .fetch_all(pool)
    .await?;
    for row in rows {
        let derived_run_at = if row.run_at.is_some() {
            None
        } else if row.kind == "auto_delete_photo" {
            Some(scheduled_delete_run_at(&row.payload, &row.created_at))
        } else {
            Some(canonical_timestamp(&row.created_at).unwrap_or(row.created_at.clone()))
        };
        let stale_lease = row.lease_owner.is_some() || row.lease_expires_at.is_some();
        if derived_run_at.is_none() && !stale_lease {
            continue;
        }
        let next_run_at = derived_run_at.as_ref().or(row.run_at.as_ref()).cloned();
        let next_generation = row
            .generation
            .saturating_add(if stale_lease { 1 } else { 0 });
        let result = if row.run_at.is_none() {
            sqlx::query(
                "UPDATE jobs
                 SET run_at = ?, lease_owner = NULL, lease_expires_at = NULL,
                     generation = ?, updated_at = ?
                 WHERE id = ? AND status = 'queued' AND generation = ? AND run_at IS NULL",
            )
            .bind(next_run_at)
            .bind(next_generation)
            .bind(&current)
            .bind(&row.id)
            .bind(row.generation)
            .execute(pool)
            .await?
        } else {
            sqlx::query(
                "UPDATE jobs
                 SET run_at = ?, lease_owner = NULL, lease_expires_at = NULL,
                     generation = ?, updated_at = ?
                 WHERE id = ? AND status = 'queued' AND generation = ? AND run_at = ?",
            )
            .bind(next_run_at)
            .bind(next_generation)
            .bind(&current)
            .bind(&row.id)
            .bind(row.generation)
            .bind(row.run_at.as_deref())
            .execute(pool)
            .await?
        };
        if result.rows_affected() == 0 {
            continue;
        }
    }
    Ok(())
}

async fn requeue_missed_auto_deletes(pool: &AnyPool, current: &str) -> Result<(), sqlx::Error> {
    let current_time = parse_timestamp(current)
        .ok_or_else(|| sqlx::Error::Protocol(format!("invalid current timestamp: {current}")))?;
    // Keep the lookup in one statement. CASE avoids evaluating JSON
    // functions on malformed legacy payloads. Validate deadlines in Rust.
    let photo_id = match dialect(pool) {
        Dialect::Sqlite => {
            "CASE WHEN json_valid(j.payload) THEN json_extract(j.payload, '$.photo_id') END"
        }
        Dialect::MySql => {
            "CASE WHEN JSON_VALID(j.payload) THEN JSON_UNQUOTE(JSON_EXTRACT(j.payload, '$.photo_id')) END"
        }
    };
    let sql = format!(
        "SELECT j.id, j.payload FROM jobs j
         WHERE j.kind = 'auto_delete_photo' AND j.status = 'completed'
           AND (EXISTS (SELECT 1 FROM photos p WHERE p.id = {photo_id})
             OR EXISTS (SELECT 1 FROM photo_trash t WHERE t.id = {photo_id}))"
    );
    let jobs = sqlx::query_as::<_, (String, String)>(&sql)
        .fetch_all(pool)
        .await?;
    for (job_id, payload) in jobs {
        let payload = serde_json::from_str::<Value>(&payload).unwrap_or(Value::Null);
        let Some(photo_id) = payload.get("photo_id").and_then(Value::as_str) else {
            continue;
        };
        let Some(delete_at) = payload
            .get("delete_at")
            .and_then(Value::as_str)
            .and_then(parse_timestamp)
        else {
            continue;
        };
        if delete_at > current_time {
            continue;
        }
        let requeued = sqlx::query(
            "UPDATE jobs
             SET status = 'queued', run_at = ?, lease_owner = NULL,
                 lease_expires_at = NULL, updated_at = ?
             WHERE id = ? AND status = 'completed'",
        )
        .bind(current)
        .bind(current)
        .bind(&job_id)
        .execute(pool)
        .await?;
        if requeued.rows_affected() == 1 {
            tracing::info!(
                job_id,
                photo_id,
                "requeued a completed auto-delete job whose photo still exists"
            );
        }
    }
    Ok(())
}

fn scheduled_delete_run_at(payload: &str, fallback: &str) -> String {
    let payload = serde_json::from_str::<Value>(payload).unwrap_or(Value::Null);
    payload
        .get("delete_at")
        .and_then(Value::as_str)
        .and_then(parse_timestamp)
        .map(format_timestamp)
        .unwrap_or_else(|| canonical_timestamp(fallback).unwrap_or_else(|| fallback.to_string()))
}

pub async fn recover_expired_leases(pool: &AnyPool) -> Result<u64, sqlx::Error> {
    recover_expired_leases_at(pool, &now()).await
}

async fn recover_expired_leases_at(pool: &AnyPool, current: &str) -> Result<u64, sqlx::Error> {
    let current_time = parse_timestamp(current).ok_or_else(|| {
        sqlx::Error::Protocol(format!("invalid worker current timestamp: {current}"))
    })?;
    let rows = sqlx::query_as::<_, WorkerJobRow>(
        "SELECT id, kind, payload, created_at, run_at, lease_owner, lease_expires_at, generation
         FROM jobs WHERE status = 'running'",
    )
    .fetch_all(pool)
    .await?;
    let mut recovered = 0;
    for row in rows {
        let expired = match row.lease_expires_at.as_deref() {
            None => true,
            Some(value) => match parse_timestamp(value) {
                Some(expires_at) => expires_at <= current_time,
                None => {
                    tracing::warn!(job_id = %row.id, "worker lease has an invalid timestamp");
                    continue;
                }
            },
        };
        if !expired {
            continue;
        }
        let run_at = row.run_at.clone().unwrap_or_else(|| {
            if row.kind == "auto_delete_photo" {
                scheduled_delete_run_at(&row.payload, &row.created_at)
            } else {
                canonical_timestamp(&row.created_at).unwrap_or(row.created_at.clone())
            }
        });
        let result = if row.lease_expires_at.is_none() {
            sqlx::query(
                "UPDATE jobs
                 SET status = 'queued', run_at = ?, lease_owner = NULL,
                     lease_expires_at = NULL, generation = generation + 1, updated_at = ?
                 WHERE id = ? AND status = 'running' AND generation = ?
                   AND lease_expires_at IS NULL",
            )
            .bind(run_at)
            .bind(current)
            .bind(&row.id)
            .bind(row.generation)
            .execute(pool)
            .await?
        } else {
            sqlx::query(
                "UPDATE jobs
                 SET status = 'queued', run_at = ?, lease_owner = NULL,
                     lease_expires_at = NULL, generation = generation + 1, updated_at = ?
                 WHERE id = ? AND status = 'running' AND generation = ?
                   AND lease_expires_at = ?",
            )
            .bind(run_at)
            .bind(current)
            .bind(&row.id)
            .bind(row.generation)
            .bind(row.lease_expires_at.as_deref())
            .execute(pool)
            .await?
        };
        recovered += result.rows_affected();
    }
    Ok(recovered)
}

/// Requeues a job and invalidates its previous execution attempt.
///
/// Retry handlers must use this helper instead of changing only status: it clears
/// the lease and scheduled run time, and increments the generation used for fencing.
pub async fn requeue_job(pool: &AnyPool, job_id: &str) -> Result<bool, sqlx::Error> {
    requeue_job_at(pool, job_id, &now()).await
}

pub async fn delete_terminal_jobs_before(
    pool: &AnyPool,
    stale_before: &str,
) -> Result<u64, sqlx::Error> {
    let threshold = parse_timestamp(stale_before).ok_or_else(|| {
        sqlx::Error::Protocol(format!(
            "invalid worker retention timestamp: {stale_before}"
        ))
    })?;
    // The scheduler can start before the core. Preserve the only record
    // of an overdue deletion before pruning old terminal jobs.
    requeue_missed_auto_deletes(pool, &now()).await?;
    let rows = sqlx::query_as::<_, (String, String, i64)>(
        "SELECT id, updated_at, generation FROM jobs WHERE status IN ('completed', 'failed')",
    )
    .fetch_all(pool)
    .await?;
    let mut deleted = 0;
    for (id, updated_at, generation) in rows {
        let expired = parse_timestamp(&updated_at)
            .map(|value| value < threshold)
            .unwrap_or(false);
        if !expired {
            continue;
        }
        let result = sqlx::query(
            "DELETE FROM jobs
             WHERE id = ? AND status IN ('completed', 'failed') AND updated_at = ?
               AND generation = ?",
        )
        .bind(id)
        .bind(updated_at)
        .bind(generation)
        .execute(pool)
        .await?;
        deleted += result.rows_affected();
    }
    Ok(deleted)
}

async fn requeue_job_at(pool: &AnyPool, job_id: &str, current: &str) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE jobs
         SET status = 'queued', run_at = NULL, lease_owner = NULL,
             lease_expires_at = NULL, generation = generation + 1, updated_at = ?
         WHERE id = ?",
    )
    .bind(current)
    .bind(job_id)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

async fn claim_due_job(
    pool: &AnyPool,
    owner: &str,
    current: &str,
    lease_expires_at: &str,
) -> Result<Option<ClaimedJob>, sqlx::Error> {
    let current_time = parse_timestamp(current).ok_or_else(|| {
        sqlx::Error::Protocol(format!("invalid worker current timestamp: {current}"))
    })?;
    let mut rows = sqlx::query_as::<_, WorkerJobRow>(
        "SELECT id, kind, payload, created_at, run_at, lease_owner, lease_expires_at, generation
         FROM jobs WHERE status = 'queued'",
    )
    .fetch_all(pool)
    .await?;
    rows.sort_by(|left, right| {
        compare_timestamp_strings(&left.created_at, &right.created_at)
            .then_with(|| left.id.cmp(&right.id))
    });
    for row in rows {
        let due = match row.run_at.as_deref() {
            None => row.kind != "auto_delete_photo",
            Some(value) => match parse_timestamp(value) {
                Some(run_at) => run_at <= current_time,
                None => {
                    tracing::warn!(job_id = %row.id, "worker job has an invalid run_at timestamp");
                    false
                }
            },
        };
        if !due {
            continue;
        }
        let next_generation = row.generation.saturating_add(1);
        let claimed = if row.run_at.is_none() {
            sqlx::query(
                "UPDATE jobs
                 SET status = 'running', lease_owner = ?, lease_expires_at = ?,
                     generation = generation + 1, updated_at = ?
                 WHERE id = ? AND status = 'queued' AND generation = ? AND run_at IS NULL",
            )
            .bind(owner)
            .bind(lease_expires_at)
            .bind(current)
            .bind(&row.id)
            .bind(row.generation)
            .execute(pool)
            .await?
        } else {
            sqlx::query(
                "UPDATE jobs
                 SET status = 'running', lease_owner = ?, lease_expires_at = ?,
                     generation = generation + 1, updated_at = ?
                 WHERE id = ? AND status = 'queued' AND generation = ? AND run_at = ?",
            )
            .bind(owner)
            .bind(lease_expires_at)
            .bind(current)
            .bind(&row.id)
            .bind(row.generation)
            .bind(row.run_at.as_deref())
            .execute(pool)
            .await?
        };
        if claimed.rows_affected() == 0 {
            continue;
        }
        let job = sqlx::query_as::<_, ClaimedJob>(
            "SELECT id, kind, payload, lease_owner, generation FROM jobs
             WHERE id = ? AND status = 'running' AND lease_owner = ? AND generation = ?",
        )
        .bind(&row.id)
        .bind(owner)
        .bind(next_generation)
        .fetch_optional(pool)
        .await?;
        if job.is_some() {
            return Ok(job);
        }
    }
    Ok(None)
}

async fn heartbeat_lease_at(
    pool: &AnyPool,
    job_id: &str,
    owner: &str,
    generation: i64,
    current: &str,
    lease_expires_at: &str,
) -> Result<bool, sqlx::Error> {
    let current_time = parse_timestamp(current).ok_or_else(|| {
        sqlx::Error::Protocol(format!("invalid worker current timestamp: {current}"))
    })?;
    for _ in 0..3 {
        let Some(current_expiry) =
            lease_expiry_for_attempt(pool, job_id, owner, generation).await?
        else {
            return Ok(false);
        };
        let Some(current_expiry) = current_expiry else {
            return Ok(false);
        };
        let Some(current_expiry_time) = parse_timestamp(&current_expiry) else {
            tracing::warn!(job_id = %job_id, "worker lease has an invalid timestamp");
            return Ok(false);
        };
        if current_expiry_time <= current_time {
            return Ok(false);
        }
        let result = sqlx::query(
            "UPDATE jobs SET lease_expires_at = ?, updated_at = ?
             WHERE id = ? AND status = 'running' AND lease_owner = ? AND generation = ?
               AND lease_expires_at = ?",
        )
        .bind(lease_expires_at)
        .bind(current)
        .bind(job_id)
        .bind(owner)
        .bind(generation)
        .bind(&current_expiry)
        .execute(pool)
        .await?;
        if result.rows_affected() == 1 {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn lease_is_current_at(
    pool: &AnyPool,
    job_id: &str,
    owner: &str,
    generation: i64,
    current: &str,
) -> Result<bool, sqlx::Error> {
    let current_time = parse_timestamp(current).ok_or_else(|| {
        sqlx::Error::Protocol(format!("invalid worker current timestamp: {current}"))
    })?;
    let Some(current_expiry) = lease_expiry_for_attempt(pool, job_id, owner, generation).await?
    else {
        return Ok(false);
    };
    let Some(current_expiry) = current_expiry else {
        return Ok(false);
    };
    Ok(parse_timestamp(&current_expiry)
        .map(|expires_at| expires_at > current_time)
        .unwrap_or(false))
}

async fn lease_expiry_for_attempt(
    pool: &AnyPool,
    job_id: &str,
    owner: &str,
    generation: i64,
) -> Result<Option<Option<String>>, sqlx::Error> {
    let row = sqlx::query_as::<_, (Option<String>,)>(
        "SELECT lease_expires_at FROM jobs
         WHERE id = ? AND status = 'running' AND lease_owner = ? AND generation = ?",
    )
    .bind(job_id)
    .bind(owner)
    .bind(generation)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|row| row.0))
}

async fn finalize_job_at(
    pool: &AnyPool,
    job_id: &str,
    owner: &str,
    generation: i64,
    status: &str,
    current: &str,
) -> Result<bool, sqlx::Error> {
    let current_time = parse_timestamp(current).ok_or_else(|| {
        sqlx::Error::Protocol(format!("invalid worker current timestamp: {current}"))
    })?;
    for _ in 0..3 {
        let Some(current_expiry) =
            lease_expiry_for_attempt(pool, job_id, owner, generation).await?
        else {
            return Ok(false);
        };
        let Some(current_expiry) = current_expiry else {
            return Ok(false);
        };
        let Some(current_expiry_time) = parse_timestamp(&current_expiry) else {
            return Ok(false);
        };
        if current_expiry_time <= current_time {
            return Ok(false);
        }
        let result = sqlx::query(
            "UPDATE jobs
             SET status = ?, lease_owner = NULL, lease_expires_at = NULL, updated_at = ?
             WHERE id = ? AND status = 'running' AND lease_owner = ? AND generation = ?
               AND lease_expires_at = ?",
        )
        .bind(status)
        .bind(current)
        .bind(job_id)
        .bind(owner)
        .bind(generation)
        .bind(&current_expiry)
        .execute(pool)
        .await?;
        if result.rows_affected() == 1 {
            return Ok(true);
        }
    }
    Ok(false)
}

fn lease_expiration_at(current: &str) -> String {
    parse_timestamp(current)
        .map(|current| format_timestamp(current + chrono::Duration::seconds(LEASE_DURATION_SECS)))
        .unwrap_or_else(|| {
            format_timestamp(Utc::now() + chrono::Duration::seconds(LEASE_DURATION_SECS))
        })
}

async fn complete_ai_task(state: &AppState, job: &ClaimedJob) -> Result<(), AppError> {
    let payload: Value = serde_json::from_str(&job.payload).unwrap_or(Value::Null);
    let task_id = payload
        .get("task_id")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("AI task id is missing"))?;
    let task = sqlx::query_as::<_, AiTask>(
        "SELECT id, user_id, photo_id, kind, status, result, created_at, updated_at
         FROM ai_tasks WHERE id = ?",
    )
    .bind(task_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("AI task not found"))?;
    if task.status == "completed" {
        return Ok(());
    }
    if !lease_is_current_at(
        &state.pool,
        &job.id,
        &job.lease_owner,
        job.generation,
        &now(),
    )
    .await?
    {
        return Ok(());
    }
    let driver = sqlx::query_as::<_, AiDriver>(
        "SELECT id, name, driver, config, enabled, created_at
         FROM ai_drivers WHERE enabled = 1 ORDER BY created_at DESC LIMIT 1",
    )
    .fetch_optional(&state.pool)
    .await?;
    let result = match driver {
        Some(driver) if driver.driver != "mock" => call_ai_driver(state, &driver, &task).await?,
        _ => r#"{"message":"AI task completed by OneimgPro worker"}"#.to_string(),
    };
    sqlx::query(
        "UPDATE ai_tasks SET status = 'completed', result = ?, updated_at = ?
         WHERE id = ? AND status <> 'completed'
           AND EXISTS (
               SELECT 1 FROM jobs
               WHERE jobs.id = ? AND jobs.status = 'running'
                 AND jobs.lease_owner = ? AND jobs.generation = ?
           )",
    )
    .bind(result)
    .bind(now())
    .bind(task_id)
    .bind(&job.id)
    .bind(&job.lease_owner)
    .bind(job.generation)
    .execute(&state.pool)
    .await?;
    Ok(())
}

async fn call_ai_driver(
    state: &AppState,
    driver: &AiDriver,
    task: &AiTask,
) -> Result<String, AppError> {
    let config: Value = serde_json::from_str(&driver.config)
        .map_err(|error| AppError::bad_request(format!("invalid AI driver config: {error}")))?;
    let endpoint = config
        .get("endpoint")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("AI driver endpoint is required"))?;
    let api_key = config
        .get("api_key")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let model = config
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("gpt-4o-mini");
    let prompt = format!(
        "OneimgPro image task '{}' for photo {}. Return a concise useful result.",
        task.kind, task.photo_id
    );
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(&task.photo_id)
    .fetch_optional(&state.pool)
    .await?;
    let content = if let Some(photo) = photo {
        let bytes = state.storage.read(&photo.path).await?;
        let image_url = format!("data:{};base64,{}", photo.mime, base64_encode(&bytes));
        serde_json::json!([
            { "type": "text", "text": prompt },
            { "type": "image_url", "image_url": { "url": image_url } }
        ])
    } else {
        serde_json::json!(prompt)
    };
    let response = reqwest::Client::new()
        .post(format!(
            "{}/chat/completions",
            endpoint.trim_end_matches('/')
        ))
        .bearer_auth(api_key)
        .header("X-Idempotency-Key", format!("oneimg-ai-{}", task.id))
        .json(&serde_json::json!({
            "model": model,
            "messages": [{ "role": "user", "content": content }]
        }))
        .send()
        .await
        .map_err(|error| AppError::internal(error.to_string()))?;
    if !response.status().is_success() {
        return Err(AppError::internal(format!(
            "AI provider returned {}",
            response.status()
        )));
    }
    let body: Value = response
        .json()
        .await
        .map_err(|error| AppError::internal(error.to_string()))?;
    let content = body
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::internal("AI provider response has no content"))?;
    Ok(serde_json::json!({ "content": content }).to_string())
}

async fn complete_photo_export(state: &AppState, job: &ClaimedJob) -> Result<(), AppError> {
    let payload: Value = serde_json::from_str(&job.payload).unwrap_or(Value::Null);
    let export_id = payload
        .get("export_id")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("export id is missing"))?;
    let export = sqlx::query_as::<_, ExportRow>(
        "SELECT id, user_id, status FROM photo_exports WHERE id = ?",
    )
    .bind(export_id)
    .fetch_optional(&state.pool)
    .await?;
    let Some(export) = export else {
        return Ok(());
    };
    if export.status == "completed" {
        return Ok(());
    }
    if !lease_is_current_at(
        &state.pool,
        &job.id,
        &job.lease_owner,
        job.generation,
        &now(),
    )
    .await?
    {
        return Ok(());
    }
    let photos = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE user_id = ? ORDER BY created_at ASC, id ASC",
    )
    .bind(&export.user_id)
    .fetch_all(&state.pool)
    .await?;
    let relative_path = format!("exports/{}/{}-{}.zip", export.id, job.id, job.generation);
    let write_result = write_zip_archive(state, job, &relative_path, &photos).await;
    if !matches!(&write_result, Ok(true)) {
        let mut transaction = crate::db::begin_write(&state.pool).await?;
        track_object_cleanup(
            &mut transaction,
            dialect(&state.pool) == Dialect::MySql,
            &job.id,
            job.generation,
            None,
            &relative_path,
        )
        .await?;
        transaction.commit().await?;
        write_result?;
        return Ok(());
    }
    let current = now();
    let updated = sqlx::query(
        "UPDATE photo_exports
         SET status = 'completed', file_path = ?, error = NULL, updated_at = ?
         WHERE id = ? AND status <> 'completed'
           AND EXISTS (
               SELECT 1 FROM jobs
               WHERE jobs.id = ? AND jobs.status = 'running'
                 AND jobs.lease_owner = ? AND jobs.generation = ?
           )",
    )
    .bind(&relative_path)
    .bind(&current)
    .bind(&export.id)
    .bind(&job.id)
    .bind(&job.lease_owner)
    .bind(job.generation)
    .execute(&state.pool)
    .await?;
    if updated.rows_affected() == 0 {
        let mut transaction = crate::db::begin_write(&state.pool).await?;
        track_object_cleanup(
            &mut transaction,
            dialect(&state.pool) == Dialect::MySql,
            &job.id,
            job.generation,
            None,
            &relative_path,
        )
        .await?;
        transaction.commit().await?;
    }
    Ok(())
}

async fn write_zip_archive(
    state: &AppState,
    job: &ClaimedJob,
    relative_path: &str,
    photos: &[Photo],
) -> Result<bool, AppError> {
    let storage_driver =
        std::env::var("ONEIMG_STORAGE_DRIVER").unwrap_or_else(|_| "local".to_string());
    if storage_driver == "local" {
        let output_path = state.config.upload_dir.join(relative_path);
        let temp = TempExport::new(temporary_export_path(&output_path));
        let temp_path = temp.path().to_path_buf();
        let upload_dir = state.config.upload_dir.clone();
        let photos = photos.to_vec();
        tokio::task::spawn_blocking(move || write_local_zip(&upload_dir, &temp_path, &photos))
            .await
            .map_err(|error| AppError::internal(error.to_string()))??;
        if !lease_is_current_at(
            &state.pool,
            &job.id,
            &job.lease_owner,
            job.generation,
            &now(),
        )
        .await?
        {
            return Ok(false);
        }
        std::fs::rename(temp.path(), &output_path)?;
        if !lease_is_current_at(
            &state.pool,
            &job.id,
            &job.lease_owner,
            job.generation,
            &now(),
        )
        .await?
        {
            return Ok(false);
        }
        return Ok(true);
    }

    let temp = TempExport::new(
        std::env::temp_dir().join(format!("oneimg-export-{}.zip", uuid::Uuid::new_v4())),
    );
    write_remote_zip(state, temp.path(), photos).await?;
    if !lease_is_current_at(
        &state.pool,
        &job.id,
        &job.lease_owner,
        job.generation,
        &now(),
    )
    .await?
    {
        return Ok(false);
    }
    remote_operation_with_timeout(
        "write",
        REMOTE_IO_TIMEOUT,
        state.storage.write_file(relative_path, temp.path()),
    )
    .await?;
    Ok(lease_is_current_at(
        &state.pool,
        &job.id,
        &job.lease_owner,
        job.generation,
        &now(),
    )
    .await?)
}

fn temporary_export_path(output_path: &Path) -> PathBuf {
    let filename = output_path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("export.zip");
    output_path.with_file_name(format!(".{filename}.{}.tmp", uuid::Uuid::new_v4()))
}

fn write_local_zip(
    upload_dir: &Path,
    output_path: &Path,
    photos: &[Photo],
) -> Result<(), AppError> {
    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let output = File::create(output_path)?;
    let mut zip = ZipWriter::new(output);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let entry_names = zip_entry_names(photos);
    for (photo, entry_name) in photos.iter().zip(entry_names) {
        let mut input = File::open(upload_dir.join(&photo.path))?;
        zip.start_file(&entry_name, options)
            .map_err(|error| AppError::internal(error.to_string()))?;
        std::io::copy(&mut input, &mut zip)?;
    }
    zip.finish()
        .map_err(|error| AppError::internal(error.to_string()))?;
    Ok(())
}

fn sanitize_zip_entry_name(filename: &str) -> String {
    let normalized = filename.replace('\\', "/");
    let basename = normalized.rsplit('/').next().unwrap_or_default();
    let sanitized = basename
        .chars()
        .map(|character| match character {
            '\0' | '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*' => '_',
            character if character.is_control() => '_',
            character => character,
        })
        .collect::<String>();
    let sanitized = sanitized.trim().trim_end_matches(['.', ' ']);
    if sanitized.is_empty() || sanitized == "." || sanitized == ".." {
        "photo".to_string()
    } else {
        sanitized.to_string()
    }
}

fn zip_entry_name_with_suffix(name: &str, suffix: usize) -> String {
    if let Some(dot) = name.rfind('.') {
        if dot > 0 && dot + 1 < name.len() {
            return format!("{}-{}{}", &name[..dot], suffix, &name[dot..]);
        }
    }
    format!("{name}-{suffix}")
}

fn zip_entry_names(photos: &[Photo]) -> Vec<String> {
    let mut used = HashSet::new();
    let mut next_suffix: HashMap<String, usize> = HashMap::new();
    photos
        .iter()
        .map(|photo| {
            let base = sanitize_zip_entry_name(&photo.filename);
            let mut candidate = base.clone();
            let mut suffix = next_suffix.get(&base).copied().unwrap_or(2);
            while !used.insert(candidate.clone()) {
                candidate = zip_entry_name_with_suffix(&base, suffix);
                suffix += 1;
            }
            next_suffix.insert(base, suffix);
            candidate
        })
        .collect()
}

fn write_remote_zip_entries_blocking<W>(
    output: W,
    mut entries: tokio::sync::mpsc::Receiver<RemoteZipEntry>,
) -> Result<(), AppError>
where
    W: Write + Seek,
{
    let mut zip = ZipWriter::new(output);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    while let Some(entry) = entries.blocking_recv() {
        zip.start_file(&entry.name, options)
            .map_err(|error| AppError::internal(error.to_string()))?;
        zip.write_all(&entry.bytes)?;
    }
    zip.finish()
        .map_err(|error| AppError::internal(error.to_string()))?;
    Ok(())
}

async fn write_remote_zip(
    state: &AppState,
    temp_path: &Path,
    photos: &[Photo],
) -> Result<(), AppError> {
    let storage = state.storage.clone();
    let output_path = temp_path.to_path_buf();
    write_remote_zip_with(
        photos,
        REMOTE_IO_TIMEOUT,
        move |path| {
            let storage = storage.clone();
            async move { storage.read(&path).await }
        },
        move || File::create(output_path).map_err(AppError::from),
    )
    .await
}

async fn write_remote_zip_with<F, Fut, W, WF>(
    photos: &[Photo],
    operation_timeout: Duration,
    read: F,
    create_writer: WF,
) -> Result<(), AppError>
where
    F: Fn(String) -> Fut + Send,
    Fut: Future<Output = Result<Vec<u8>, AppError>> + Send,
    W: Write + Seek + Send + 'static,
    WF: FnOnce() -> Result<W, AppError> + Send + 'static,
{
    let entry_names = zip_entry_names(photos);
    let (sender, receiver) = tokio::sync::mpsc::channel(ZIP_WRITER_CHANNEL_CAPACITY);
    let writer = tokio::task::spawn_blocking(move || {
        let output = create_writer()?;
        write_remote_zip_entries_blocking(output, receiver)
    });
    let mut operation_error = None;
    let mut writer_stopped = false;
    for (photo, name) in photos.iter().zip(entry_names) {
        let bytes = match remote_operation_with_timeout(
            "read",
            operation_timeout,
            read(photo.path.clone()),
        )
        .await
        {
            Ok(bytes) => bytes,
            Err(error) => {
                operation_error = Some(error);
                break;
            }
        };
        match tokio::time::timeout(
            operation_timeout,
            sender.send(RemoteZipEntry { name, bytes }),
        )
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(_)) => {
                writer_stopped = true;
                break;
            }
            Err(_) => {
                operation_error = Some(AppError::internal(
                    "remote ZIP writer backpressure timed out",
                ));
                break;
            }
        }
    }
    drop(sender);
    let writer_result = match writer.await {
        Ok(result) => result,
        Err(error) => Err(AppError::internal(error.to_string())),
    };
    if let Some(error) = operation_error {
        return Err(error);
    }
    if writer_stopped && writer_result.is_ok() {
        return Err(AppError::internal("remote ZIP writer stopped"));
    }
    writer_result
}

async fn remote_operation_with_timeout<T>(
    operation: &str,
    timeout: Duration,
    future: impl Future<Output = Result<T, AppError>>,
) -> Result<T, AppError> {
    match tokio::time::timeout(timeout, future).await {
        Ok(result) => result,
        Err(_) => Err(AppError::internal(format!(
            "remote storage {operation} timed out"
        ))),
    }
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut output = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let first = chunk[0];
        let second = *chunk.get(1).unwrap_or(&0);
        let third = *chunk.get(2).unwrap_or(&0);
        output.push(TABLE[(first >> 2) as usize] as char);
        output.push(TABLE[(((first & 0b11) << 4) | (second >> 4)) as usize] as char);
        if chunk.len() > 1 {
            output.push(TABLE[(((second & 0b1111) << 2) | (third >> 6)) as usize] as char);
        } else {
            output.push('=');
        }
        if chunk.len() > 2 {
            output.push(TABLE[(third & 0b111111) as usize] as char);
        } else {
            output.push('=');
        }
    }
    output
}

async fn complete_upgrade_download(state: &AppState, job: &ClaimedJob) -> Result<(), AppError> {
    if !lease_is_current_at(
        &state.pool,
        &job.id,
        &job.lease_owner,
        job.generation,
        &now(),
    )
    .await?
    {
        return Ok(());
    }
    let payload: Value = serde_json::from_str(&job.payload).unwrap_or(Value::Null);
    let version = payload
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or(APP_VERSION);
    let manifest = serde_json::json!({
        "brand": state.config.brand,
        "version": version,
        "downloaded_at": now(),
        "license_mode": state.config.license_mode
    });
    let relative_path = format!("upgrades/attempts/{}-{}.json", job.id, job.generation);
    let body = serde_json::to_vec_pretty(&manifest)
        .map_err(|error| AppError::internal(error.to_string()))?;
    remote_operation_with_timeout(
        "write",
        REMOTE_IO_TIMEOUT,
        state.storage.write(&relative_path, body),
    )
    .await?;
    if !publish_upgrade_current(&state.pool, job, &relative_path).await? {
        track_upgrade_cleanup(state, &job.id, job.generation, &relative_path).await;
    }
    Ok(())
}

async fn publish_upgrade_current(
    pool: &AnyPool,
    job: &ClaimedJob,
    relative_path: &str,
) -> Result<bool, AppError> {
    let current = now();
    let current_time = parse_timestamp(&current)
        .ok_or_else(|| AppError::internal("invalid worker current timestamp"))?;
    let db_dialect = dialect(pool);
    let mut transaction = crate::db::begin_write(pool).await?;
    if !lock_job_for_update(&mut transaction, job, &current_time, db_dialect).await? {
        transaction.rollback().await?;
        return Ok(false);
    }
    let job_created_at =
        sqlx::query_scalar::<_, String>("SELECT created_at FROM jobs WHERE id = ?")
            .bind(&job.id)
            .fetch_one(&mut *transaction)
            .await?;
    let select_sql = if db_dialect == Dialect::MySql {
        "SELECT object_path, job_id, generation, job_created_at
         FROM upgrade_current WHERE id = 'current' FOR UPDATE"
    } else {
        "SELECT object_path, job_id, generation, job_created_at
         FROM upgrade_current WHERE id = 'current'"
    };
    let previous = sqlx::query_as::<_, UpgradeCurrentRow>(select_sql)
        .fetch_one(&mut *transaction)
        .await?;
    let is_newer = previous.job_id.is_empty()
        || upgrade_attempt_ordering(&job.id, job.generation, &job_created_at, &previous)
            == Ordering::Greater;
    if !is_newer {
        transaction.rollback().await?;
        return Ok(false);
    }
    let updated = sqlx::query(
        "UPDATE upgrade_current
         SET object_path = ?, job_id = ?, generation = ?, job_created_at = ?, updated_at = ?
         WHERE id = 'current' AND job_id = ? AND generation = ? AND job_created_at = ?",
    )
    .bind(relative_path)
    .bind(&job.id)
    .bind(job.generation)
    .bind(&job_created_at)
    .bind(&current)
    .bind(&previous.job_id)
    .bind(previous.generation)
    .bind(&previous.job_created_at)
    .execute(&mut *transaction)
    .await?;
    if updated.rows_affected() != 1 {
        transaction.rollback().await?;
        return Ok(false);
    }
    if previous.object_path != relative_path
        && previous.object_path.starts_with("upgrades/attempts/")
        && !previous.job_id.is_empty()
    {
        insert_cleanup_record(
            &mut transaction,
            db_dialect,
            &previous.job_id,
            previous.generation,
            None,
            &previous.object_path,
            &current,
        )
        .await?;
    }
    transaction.commit().await?;
    Ok(true)
}

fn upgrade_attempt_ordering(
    candidate_job_id: &str,
    candidate_generation: i64,
    candidate_created_at: &str,
    current: &UpgradeCurrentRow,
) -> Ordering {
    if candidate_job_id == current.job_id {
        return candidate_generation.cmp(&current.generation);
    }
    match (
        parse_timestamp(candidate_created_at),
        parse_timestamp(&current.job_created_at),
    ) {
        (Some(candidate), Some(current)) => candidate.cmp(&current),
        _ => candidate_created_at.cmp(&current.job_created_at),
    }
    .then_with(|| candidate_job_id.cmp(&current.job_id))
    .then_with(|| candidate_generation.cmp(&current.generation))
}

async fn track_upgrade_cleanup(state: &AppState, job_id: &str, generation: i64, path: &str) {
    let result = async {
        let mut transaction = crate::db::begin_write(&state.pool).await?;
        track_object_cleanup(
            &mut transaction,
            dialect(&state.pool) == Dialect::MySql,
            job_id,
            generation,
            None,
            path,
        )
        .await?;
        transaction.commit().await?;
        Ok::<(), sqlx::Error>(())
    }
    .await;
    if let Err(error) = result {
        tracing::warn!(%error, job_id, generation, path, "failed to queue upgrade object cleanup");
    }
}

async fn complete_auto_delete(state: &AppState, job: &ClaimedJob) -> Result<(), AppError> {
    let payload: Value = serde_json::from_str(&job.payload).unwrap_or(Value::Null);
    let photo_id = payload
        .get("photo_id")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("auto-delete photo id is missing"))?
        .to_string();
    delete_photo_with_cleanup(&state.pool, job, &photo_id).await?;
    let current = now();
    process_object_cleanup_at(&state.pool, &state.storage, &current, Some(&job.id)).await?;
    let pending = cleanup_count_for_job(&state.pool, &job.id).await?;
    if pending > 0 {
        return Err(AppError::internal(format!(
            "auto-delete object cleanup is still pending for photo {photo_id}"
        )));
    }
    Ok(())
}

pub async fn delete_photo_now(
    state: &AppState,
    photo_id: &str,
    user_id: &str,
) -> Result<bool, AppError> {
    let job_id = uuid::Uuid::new_v4().to_string();
    let owner = uuid::Uuid::new_v4().to_string();
    let current = now();
    let lease_expires_at = lease_expiration_at(&current);
    let payload = serde_json::json!({
        "photo_id": photo_id,
        "delete_at": current,
    })
    .to_string();
    sqlx::query(
        "INSERT INTO jobs
         (id, user_id, kind, status, payload, created_at, updated_at, run_at,
          lease_owner, lease_expires_at, generation)
         VALUES (?, ?, 'auto_delete_photo', 'running', ?, ?, ?, ?, ?, ?, 1)",
    )
    .bind(&job_id)
    .bind(user_id)
    .bind(payload)
    .bind(&current)
    .bind(&current)
    .bind(&current)
    .bind(&owner)
    .bind(&lease_expires_at)
    .execute(&state.pool)
    .await?;
    let job = sqlx::query_as::<_, ClaimedJob>(
        "SELECT id, kind, payload, lease_owner, generation FROM jobs
         WHERE id = ? AND status = 'running' AND lease_owner = ? AND generation = 1",
    )
    .bind(&job_id)
    .bind(&owner)
    .fetch_one(&state.pool)
    .await?;
    let execution = async {
        let deleted = delete_photo_with_cleanup(&state.pool, &job, photo_id).await?;
        if deleted {
            if let Err(error) =
                process_object_cleanup_at(&state.pool, &state.storage, &now(), Some(&job.id)).await
            {
                tracing::warn!(%error, job_id = %job.id, "immediate object cleanup failed; durable retry remains queued");
            }
        }
        Ok::<bool, AppError>(deleted)
    };
    let Some(result) = drive_with_heartbeat(execution, &state.pool, &job, HEARTBEAT_INTERVAL).await
    else {
        return Err(AppError::internal("photo delete lease was lost"));
    };
    let status = if result.is_ok() {
        "completed"
    } else {
        "failed"
    };
    let finalized = finalize_job_at(
        &state.pool,
        &job.id,
        &job.lease_owner,
        job.generation,
        status,
        &now(),
    )
    .await?;
    if !finalized {
        return Err(AppError::internal("photo delete lease was lost"));
    }
    result
}

async fn delete_photo_with_cleanup(
    pool: &AnyPool,
    job: &ClaimedJob,
    photo_id: &str,
) -> Result<bool, AppError> {
    delete_photo_with_cleanup_at(pool, job, photo_id, &now()).await
}

async fn delete_photo_with_cleanup_at(
    pool: &AnyPool,
    job: &ClaimedJob,
    photo_id: &str,
    current: &str,
) -> Result<bool, AppError> {
    let db_dialect = dialect(pool);
    let current_time = parse_timestamp(current)
        .ok_or_else(|| AppError::internal("invalid worker current timestamp"))?;
    let mut transaction = crate::db::begin_write(pool).await?;
    let outcome: Result<bool, AppError> = async {
        if !lock_job_for_update(&mut transaction, job, &current_time, db_dialect).await? {
            return Ok(false);
        }
        let trash_sql = if db_dialect == Dialect::MySql {
            "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size,
                    width, height, created_at, deleted_at, deleted_by
             FROM photo_trash WHERE id = ? FOR UPDATE"
        } else {
            "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size,
                    width, height, created_at, deleted_at, deleted_by
             FROM photo_trash WHERE id = ?"
        };
        let photo_sql = if db_dialect == Dialect::MySql {
            "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
             FROM photos WHERE id = ? FOR UPDATE"
        } else {
            "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
             FROM photos WHERE id = ?"
        };
        let trash = sqlx::query_as::<_, PhotoTrash>(trash_sql)
            .bind(photo_id)
            .fetch_optional(&mut *transaction)
            .await?;
        let (photo, in_trash) = if let Some(trash) = trash {
            (photo_from_trash(trash), true)
        } else if let Some(photo) = sqlx::query_as::<_, Photo>(photo_sql)
            .bind(photo_id)
            .fetch_optional(&mut *transaction)
            .await?
        {
            (photo, false)
        } else if db_dialect == Dialect::MySql {
            let trash = sqlx::query_as::<_, PhotoTrash>(trash_sql)
                .bind(photo_id)
                .fetch_optional(&mut *transaction)
                .await?;
            // A concurrent move into trash may commit while the locking read
            // above waits. Recheck trash before treating the deadline as a no-op.
            let Some(trash) = trash else {
                return Ok(false);
            };
            (photo_from_trash(trash), true)
        } else {
            return Ok(false);
        };
        let delete_sql = if in_trash {
            "DELETE FROM photo_trash
             WHERE id = ? AND EXISTS (
                 SELECT 1 FROM jobs
                 WHERE jobs.id = ? AND jobs.status = 'running'
                   AND jobs.lease_owner = ? AND jobs.generation = ?
             )"
        } else {
            "DELETE FROM photos
             WHERE id = ? AND EXISTS (
                 SELECT 1 FROM jobs
                 WHERE jobs.id = ? AND jobs.status = 'running'
                   AND jobs.lease_owner = ? AND jobs.generation = ?
             )"
        };
        let deleted = sqlx::query(delete_sql)
        .bind(&photo.id)
        .bind(&job.id)
        .bind(&job.lease_owner)
        .bind(job.generation)
        .execute(&mut *transaction)
        .await?;
        if deleted.rows_affected() == 0 {
            return Ok(false);
        }
        if in_trash {
            sqlx::query("DELETE FROM photo_trash_shares WHERE photo_id = ?")
                .bind(&photo.id)
                .execute(&mut *transaction)
                .await?;
        }
        let capacity_exists = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM user_capacities WHERE user_id = ?",
        )
        .bind(&photo.user_id)
        .fetch_one(&mut *transaction)
        .await?;
        if capacity_exists > 0 {
            let capacity_sql = if db_dialect == Dialect::MySql {
                "UPDATE user_capacities
                 SET used_bytes = GREATEST(used_bytes - ?, 0), updated_at = ?
                 WHERE user_id = ?"
            } else {
                "UPDATE user_capacities
                 SET used_bytes = MAX(used_bytes - ?, 0), updated_at = ?
                 WHERE user_id = ?"
            };
            sqlx::query(capacity_sql)
                .bind(photo.size)
        .bind(current)
                .bind(&photo.user_id)
                .execute(&mut *transaction)
                .await?;
        }
        let mut paths = vec![photo.path.as_str()];
        if let Some(thumbnail_path) = photo.thumbnail_path.as_deref() {
            if thumbnail_path != photo.path {
                paths.push(thumbnail_path);
            }
        }
        for path in paths {
            insert_cleanup_record(
                &mut transaction,
                db_dialect,
                &job.id,
                job.generation,
                Some(&photo.id),
                path,
                current,
            )
            .await?;
        }
        Ok(true)
    }
    .await;
    match outcome {
        Ok(deleted) => {
            transaction.commit().await?;
            Ok(deleted)
        }
        Err(error) => {
            transaction.rollback().await?;
            Err(error)
        }
    }
}

fn photo_from_trash(trash: PhotoTrash) -> Photo {
    Photo {
        id: trash.id,
        user_id: trash.user_id,
        album_id: trash.album_id,
        filename: trash.filename,
        path: trash.path,
        thumbnail_path: trash.thumbnail_path,
        mime: trash.mime,
        size: trash.size,
        width: trash.width,
        height: trash.height,
        created_at: trash.created_at,
    }
}

async fn lock_job_for_update(
    transaction: &mut Transaction<'_, Any>,
    job: &ClaimedJob,
    current_time: &DateTime<Utc>,
    db_dialect: Dialect,
) -> Result<bool, sqlx::Error> {
    let sql = if db_dialect == Dialect::MySql {
        "SELECT lease_expires_at FROM jobs
         WHERE id = ? AND status = 'running' AND lease_owner = ? AND generation = ?
         FOR UPDATE"
    } else {
        "SELECT lease_expires_at FROM jobs
         WHERE id = ? AND status = 'running' AND lease_owner = ? AND generation = ?"
    };
    let row = sqlx::query_as::<_, (Option<String>,)>(sql)
        .bind(&job.id)
        .bind(&job.lease_owner)
        .bind(job.generation)
        .fetch_optional(&mut **transaction)
        .await?;
    let Some((Some(lease_expires_at),)) = row else {
        return Ok(false);
    };
    Ok(parse_timestamp(&lease_expires_at)
        .map(|expires_at| expires_at > *current_time)
        .unwrap_or(false))
}

async fn insert_cleanup_record(
    transaction: &mut Transaction<'_, Any>,
    db_dialect: Dialect,
    job_id: &str,
    generation: i64,
    photo_id: Option<&str>,
    object_path: &str,
    current: &str,
) -> Result<(), sqlx::Error> {
    let id = cleanup_id(job_id, generation, object_path);
    let sql = if db_dialect == Dialect::MySql {
        "INSERT INTO worker_object_cleanup
         (id, job_id, generation, photo_id, object_path, attempts, next_attempt_at,
          last_error, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, 0, ?, NULL, ?, ?)
         ON DUPLICATE KEY UPDATE id = id"
    } else {
        "INSERT INTO worker_object_cleanup
         (id, job_id, generation, photo_id, object_path, attempts, next_attempt_at,
          last_error, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, 0, ?, NULL, ?, ?)
         ON CONFLICT(id) DO NOTHING"
    };
    sqlx::query(sql)
        .bind(id)
        .bind(job_id)
        .bind(generation)
        .bind(photo_id)
        .bind(object_path)
        .bind(current)
        .bind(current)
        .bind(current)
        .execute(&mut **transaction)
        .await?;
    Ok(())
}

pub async fn track_object_cleanup(
    transaction: &mut Transaction<'_, Any>,
    mysql: bool,
    job_id: &str,
    generation: i64,
    photo_id: Option<&str>,
    object_path: &str,
) -> Result<(), sqlx::Error> {
    insert_cleanup_record(
        transaction,
        if mysql {
            Dialect::MySql
        } else {
            Dialect::Sqlite
        },
        job_id,
        generation,
        photo_id,
        object_path,
        &now(),
    )
    .await
}

fn cleanup_id(job_id: &str, generation: i64, object_path: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(job_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(generation.to_string().as_bytes());
    hasher.update(b"\0");
    hasher.update(object_path.as_bytes());
    hex::encode(hasher.finalize())
}

pub async fn process_object_cleanup(pool: &AnyPool, storage: &Storage) -> Result<u64, AppError> {
    process_object_cleanup_at(pool, storage, &now(), None).await
}

async fn process_object_cleanup_at(
    pool: &AnyPool,
    storage: &Storage,
    current: &str,
    job_id: Option<&str>,
) -> Result<u64, AppError> {
    let current_time = parse_timestamp(current)
        .ok_or_else(|| AppError::internal("invalid worker current timestamp"))?;
    let rows = if let Some(job_id) = job_id {
        sqlx::query_as::<_, CleanupRow>(
            "SELECT id, job_id, generation, photo_id, object_path, attempts, next_attempt_at
             FROM worker_object_cleanup WHERE job_id = ?",
        )
        .bind(job_id)
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query_as::<_, CleanupRow>(
            "SELECT id, job_id, generation, photo_id, object_path, attempts, next_attempt_at
             FROM worker_object_cleanup",
        )
        .fetch_all(pool)
        .await?
    };
    let mut cleaned = 0;
    for row in rows {
        let due = parse_timestamp(&row.next_attempt_at)
            .map(|next_attempt| next_attempt <= current_time)
            .unwrap_or(false);
        if !due {
            continue;
        }
        if process_cleanup_row(pool, storage, &row, current, &current_time).await? {
            cleaned += 1;
        }
    }
    Ok(cleaned)
}

async fn process_cleanup_row(
    pool: &AnyPool,
    storage: &Storage,
    row: &CleanupRow,
    current: &str,
    current_time: &DateTime<Utc>,
) -> Result<bool, AppError> {
    process_cleanup_row_with(pool, row, current, current_time, |path| {
        let storage = storage.clone();
        Box::pin(async move { storage.delete(&path).await })
    })
    .await
}

type DeleteObjectFuture = Pin<Box<dyn Future<Output = Result<(), AppError>> + Send>>;

async fn process_cleanup_row_with<F>(
    pool: &AnyPool,
    row: &CleanupRow,
    current: &str,
    current_time: &DateTime<Utc>,
    delete: F,
) -> Result<bool, AppError>
where
    F: FnOnce(String) -> DeleteObjectFuture,
{
    let claimed_attempt = row.attempts.saturating_add(1);
    let claim_until =
        format_timestamp(*current_time + chrono::Duration::seconds(CLEANUP_LEASE_SECS));
    let claimed = sqlx::query(
        "UPDATE worker_object_cleanup
         SET attempts = attempts + 1, next_attempt_at = ?, updated_at = ?
         WHERE id = ? AND attempts = ? AND next_attempt_at = ?",
    )
    .bind(claim_until)
    .bind(current)
    .bind(&row.id)
    .bind(row.attempts)
    .bind(&row.next_attempt_at)
    .execute(pool)
    .await?;
    if claimed.rows_affected() == 0 {
        return Ok(false);
    }
    if let Some(photo_id) = row.photo_id.as_deref() {
        let photo = sqlx::query_as::<_, (String, Option<String>)>(
            "SELECT path, thumbnail_path FROM photos WHERE id = ?",
        )
        .bind(photo_id)
        .fetch_optional(pool)
        .await?;
        if let Some((path, thumbnail_path)) = photo {
            if path == row.object_path
                || thumbnail_path.as_deref() == Some(row.object_path.as_str())
            {
                delete_cleanup_row(pool, &row.id, claimed_attempt).await?;
                tracing::warn!(
                    cleanup_id = %row.id,
                    photo_id = %photo_id,
                    "object cleanup skipped because the photo path is in use"
                );
                return Ok(true);
            }
        }
    }
    match delete(row.object_path.clone()).await {
        Ok(()) => {
            delete_cleanup_row(pool, &row.id, claimed_attempt).await?;
            Ok(true)
        }
        Err(error) if object_is_missing(&error) => {
            delete_cleanup_row(pool, &row.id, claimed_attempt).await?;
            Ok(true)
        }
        Err(error) => {
            let backoff = 2_i64
                .pow(claimed_attempt.clamp(1, 8) as u32)
                .min(CLEANUP_MAX_BACKOFF_SECS);
            let retry_at = format_timestamp(*current_time + chrono::Duration::seconds(backoff));
            let message = error.to_string();
            sqlx::query(
                "UPDATE worker_object_cleanup
                 SET next_attempt_at = ?, last_error = ?, updated_at = ?
                 WHERE id = ? AND attempts = ?",
            )
            .bind(retry_at)
            .bind(&message)
            .bind(current)
            .bind(&row.id)
            .bind(claimed_attempt)
            .execute(pool)
            .await?;
            tracing::warn!(
                cleanup_id = %row.id,
                job_id = %row.job_id,
                generation = row.generation,
                object_path = %row.object_path,
                %error,
                "object cleanup will be retried"
            );
            Ok(false)
        }
    }
}

async fn delete_cleanup_row(
    pool: &AnyPool,
    cleanup_id: &str,
    attempt: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM worker_object_cleanup WHERE id = ? AND attempts = ?")
        .bind(cleanup_id)
        .bind(attempt)
        .execute(pool)
        .await?;
    Ok(())
}

async fn cleanup_count_for_job(pool: &AnyPool, job_id: &str) -> Result<u64, sqlx::Error> {
    let count =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM worker_object_cleanup WHERE job_id = ?")
            .bind(job_id)
            .fetch_one(pool)
            .await?;
    Ok(count.max(0) as u64)
}

fn object_is_missing(error: &AppError) -> bool {
    let message = error.to_string().to_ascii_lowercase();
    message.contains("not found") || message.contains("notfound")
}

async fn complete_scan_task(state: &AppState, job: &ClaimedJob) -> Result<(), AppError> {
    let payload: Value = serde_json::from_str(&job.payload).unwrap_or(Value::Null);
    let task_id = payload
        .get("task_id")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("scan task id is missing"))?;
    let task_status = sqlx::query_scalar::<_, String>("SELECT status FROM scan_tasks WHERE id = ?")
        .bind(task_id)
        .fetch_optional(&state.pool)
        .await?;
    if task_status.as_deref() == Some("completed") {
        return Ok(());
    }
    if !lease_is_current_at(
        &state.pool,
        &job.id,
        &job.lease_owner,
        job.generation,
        &now(),
    )
    .await?
    {
        return Ok(());
    }
    let driver = sqlx::query_as::<_, ScanDriver>(
        "SELECT id, name, driver, config, enabled, created_at
         FROM scan_drivers WHERE enabled = 1 ORDER BY created_at DESC LIMIT 1",
    )
    .fetch_optional(&state.pool)
    .await?;
    let result = match driver {
        Some(driver) if driver.driver == "http" => call_scan_driver(&driver, task_id).await?,
        _ => r#"{"passed":true,"message":"scan completed by OneimgPro worker"}"#.to_string(),
    };
    sqlx::query(
        "UPDATE scan_tasks SET status = 'completed', result = ?, updated_at = ?
         WHERE id = ? AND status <> 'completed'
           AND EXISTS (
               SELECT 1 FROM jobs
               WHERE jobs.id = ? AND jobs.status = 'running'
                 AND jobs.lease_owner = ? AND jobs.generation = ?
           )",
    )
    .bind(result)
    .bind(now())
    .bind(task_id)
    .bind(&job.id)
    .bind(&job.lease_owner)
    .bind(job.generation)
    .execute(&state.pool)
    .await?;
    Ok(())
}

async fn call_scan_driver(driver: &ScanDriver, task_id: &str) -> Result<String, AppError> {
    let config: Value = serde_json::from_str(&driver.config)
        .map_err(|error| AppError::bad_request(format!("invalid scan config: {error}")))?;
    let endpoint = config
        .get("endpoint")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("scan endpoint is required"))?;
    let response = reqwest::Client::new()
        .post(endpoint)
        .header("X-Idempotency-Key", format!("oneimg-scan-{task_id}"))
        .json(&serde_json::json!({ "task_id": task_id }))
        .send()
        .await
        .map_err(|error| AppError::internal(error.to_string()))?;
    if !response.status().is_success() {
        return Err(AppError::internal(format!(
            "scan provider returned {}",
            response.status()
        )));
    }
    let body: Value = response
        .json()
        .await
        .map_err(|error| AppError::internal(error.to_string()))?;
    Ok(body.to_string())
}

fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn format_timestamp(value: DateTime<Utc>) -> String {
    if value.timestamp_subsec_nanos() == 0 {
        value.to_rfc3339_opts(SecondsFormat::Secs, true)
    } else {
        value.to_rfc3339_opts(SecondsFormat::Nanos, true)
    }
}

fn canonical_timestamp(value: &str) -> Option<String> {
    parse_timestamp(value).map(format_timestamp)
}

fn parse_timestamp(value: &str) -> Option<DateTime<Utc>> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    if let Ok(parsed) = DateTime::parse_from_rfc3339(value) {
        return Some(parsed.with_timezone(&Utc));
    }
    if let Ok(parsed) = DateTime::parse_from_rfc2822(value) {
        return Some(parsed.with_timezone(&Utc));
    }
    for format in [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
    ] {
        if let Ok(parsed) = NaiveDateTime::parse_from_str(value, format) {
            return Some(parsed.and_utc());
        }
    }
    NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .ok()
        .and_then(|date| date.and_hms_opt(0, 0, 0))
        .map(|date| date.and_utc())
}

fn compare_timestamp_strings(left: &str, right: &str) -> Ordering {
    match (parse_timestamp(left), parse_timestamp(right)) {
        (Some(left_time), Some(right_time)) => left_time.cmp(&right_time),
        (Some(_), None) => Ordering::Greater,
        (None, Some(_)) => Ordering::Less,
        (None, None) => left.cmp(right),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        base64_encode, claim_due_job, cleanup_count_for_job, delete_photo_with_cleanup_at,
        delete_terminal_jobs_before, drive_with_database_retries, drive_with_heartbeat,
        finalize_job_at, heartbeat_lease_at, parse_timestamp, prepare_scheduled_jobs,
        process_cleanup_row_with, publish_upgrade_current, recover_expired_leases_at,
        remote_operation_with_timeout, requeue_job_at, requeue_missed_auto_deletes,
        upgrade_attempt_ordering, write_local_zip, write_remote_zip_with, zip_entry_names,
        ClaimedJob, CleanupRow, DeleteObjectFuture, UpgradeCurrentRow,
    };
    use crate::error::AppError;
    use crate::models::Photo;
    use sqlx::any::{install_default_drivers, AnyPoolOptions};
    use sqlx::AnyPool;
    use std::fs::File;
    use std::io::{Cursor, Read, Seek, SeekFrom, Write};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    const CURRENT: &str = "2026-01-01T00:00:10Z";
    const PAST: &str = "2026-01-01T00:00:05Z";
    const FUTURE: &str = "2026-01-01T00:01:00Z";
    const LEASE_EXPIRY: &str = "2026-01-01T00:00:40Z";

    #[tokio::test]
    async fn transient_database_lock_is_retried_without_failing_the_job() {
        let pool = empty_pool().await;
        let job = ClaimedJob {
            id: "job".to_string(),
            kind: "scan_photo".to_string(),
            payload: "{}".to_string(),
            lease_owner: "owner-a".to_string(),
            generation: 1,
        };
        let attempts = std::sync::atomic::AtomicU8::new(0);
        let result = drive_with_database_retries(
            || {
                let attempt = attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                async move {
                    if attempt == 0 {
                        Err(crate::error::AppError::internal("database is locked"))
                    } else {
                        Ok(attempt)
                    }
                }
            },
            &pool,
            &job,
        )
        .await
        .expect("job execution must not lose its lease");

        assert_eq!(result.unwrap(), 1);
        assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    struct DropFlag(Arc<AtomicBool>);

    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    struct GatedWriter {
        inner: Cursor<Vec<u8>>,
        started: Arc<AtomicBool>,
        release: Arc<AtomicBool>,
    }

    impl Write for GatedWriter {
        fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
            self.started.store(true, Ordering::SeqCst);
            while !self.release.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
            self.inner.write(buffer)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            self.inner.flush()
        }
    }

    impl Seek for GatedWriter {
        fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
            self.inner.seek(position)
        }
    }

    async fn empty_pool() -> AnyPool {
        install_default_drivers();
        AnyPoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap()
    }

    async fn test_pool() -> AnyPool {
        let pool = empty_pool().await;
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        pool
    }

    #[allow(clippy::too_many_arguments)]
    async fn insert_job(
        pool: &AnyPool,
        id: &str,
        kind: &str,
        status: &str,
        payload: &str,
        run_at: Option<&str>,
        lease_owner: Option<&str>,
        lease_expires_at: Option<&str>,
    ) {
        let created_at = "2026-01-01T00:00:00Z";
        sqlx::query(
            "INSERT INTO jobs
             (id, user_id, kind, status, payload, created_at, updated_at,
              run_at, lease_owner, lease_expires_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind("user-1")
        .bind(kind)
        .bind(status)
        .bind(payload)
        .bind(created_at)
        .bind(created_at)
        .bind(run_at)
        .bind(lease_owner)
        .bind(lease_expires_at)
        .execute(pool)
        .await
        .unwrap();
    }

    async fn job_row(
        pool: &AnyPool,
        id: &str,
    ) -> (String, Option<String>, Option<String>, Option<String>) {
        sqlx::query_as::<_, (String, Option<String>, Option<String>, Option<String>)>(
            "SELECT status, run_at, lease_owner, lease_expires_at FROM jobs WHERE id = ?",
        )
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
    }

    async fn job_generation(pool: &AnyPool, id: &str) -> i64 {
        sqlx::query_scalar::<_, i64>("SELECT generation FROM jobs WHERE id = ?")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    async fn set_generation(pool: &AnyPool, id: &str, generation: i64) {
        sqlx::query("UPDATE jobs SET generation = ? WHERE id = ?")
            .bind(generation)
            .bind(id)
            .execute(pool)
            .await
            .unwrap();
    }

    async fn insert_photo(pool: &AnyPool, id: &str, path: &str, size: i64) {
        sqlx::query(
            "INSERT INTO users (id, email, name, password_hash, role, created_at)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind("user-1")
        .bind("user-1@example.com")
        .bind("User")
        .bind("!")
        .bind("user")
        .bind(PAST)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO photos
             (id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at)
             VALUES (?, ?, NULL, ?, ?, NULL, ?, ?, NULL, NULL, ?)",
        )
        .bind(id)
        .bind("user-1")
        .bind(id)
        .bind(path)
        .bind("text/plain")
        .bind(size)
        .bind(PAST)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO user_capacities (user_id, capacity_bytes, used_bytes, updated_at)
             VALUES (?, ?, ?, ?)",
        )
        .bind("user-1")
        .bind(1000)
        .bind(size)
        .bind(PAST)
        .execute(pool)
        .await
        .unwrap();
    }

    async fn used_bytes(pool: &AnyPool) -> i64 {
        sqlx::query_scalar::<_, i64>(
            "SELECT used_bytes FROM user_capacities WHERE user_id = 'user-1'",
        )
        .fetch_one(pool)
        .await
        .unwrap()
    }

    async fn photo_count(pool: &AnyPool, id: &str) -> i64 {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM photos WHERE id = ?")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    async fn cleanup_row(pool: &AnyPool, job_id: &str) -> CleanupRow {
        sqlx::query_as::<_, CleanupRow>(
            "SELECT id, job_id, generation, photo_id, object_path, attempts, next_attempt_at
             FROM worker_object_cleanup WHERE job_id = ?",
        )
        .bind(job_id)
        .fetch_one(pool)
        .await
        .unwrap()
    }

    fn failing_delete(_path: String) -> DeleteObjectFuture {
        Box::pin(async { Err(AppError::internal("storage unavailable")) })
    }

    fn successful_delete(_path: String) -> DeleteObjectFuture {
        Box::pin(async { Ok(()) })
    }

    fn photo_for_zip(id: &str, filename: &str, path: &str) -> Photo {
        Photo {
            id: id.to_string(),
            user_id: "user-1".to_string(),
            album_id: None,
            filename: filename.to_string(),
            path: path.to_string(),
            thumbnail_path: None,
            mime: "text/plain".to_string(),
            size: 1,
            width: None,
            height: None,
            created_at: PAST.to_string(),
        }
    }

    async fn seed_upgrade_publish(pool: &AnyPool) -> ClaimedJob {
        for (id, owner, created_at) in [
            ("old", "old-owner", "2026-01-01T00:00:00Z"),
            ("new", "new-owner", "2026-01-02T00:00:00Z"),
        ] {
            insert_job(
                pool,
                id,
                "upgrade_download",
                "running",
                "{}",
                Some(PAST),
                Some(owner),
                Some("2999-01-01T00:00:00Z"),
            )
            .await;
            sqlx::query("UPDATE jobs SET created_at = ? WHERE id = ?")
                .bind(created_at)
                .bind(id)
                .execute(pool)
                .await
                .unwrap();
        }
        set_generation(pool, "old", 7).await;
        sqlx::query(
            "UPDATE upgrade_current
             SET object_path = 'upgrades/attempts/old-7.json', job_id = 'old', generation = 7,
                 job_created_at = '2026-01-01T00:00:00Z'
             WHERE id = 'current'",
        )
        .execute(pool)
        .await
        .unwrap();
        ClaimedJob {
            id: "new".to_string(),
            kind: "upgrade_download".to_string(),
            payload: "{}".to_string(),
            lease_owner: "new-owner".to_string(),
            generation: 0,
        }
    }

    #[test]
    fn base64_encodes_with_padding() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"hello"), "aGVsbG8=");
    }

    #[test]
    fn zip_entry_names_are_safe_and_deterministic() {
        let photos = vec![
            photo_for_zip("1", "../photo.png", "1"),
            photo_for_zip("2", "/tmp/photo.png", "2"),
            photo_for_zip("3", "..\\photo.png", "3"),
            photo_for_zip("4", "photo.png", "4"),
            photo_for_zip("5", "photo-2.png", "5"),
        ];
        let expected = vec![
            "photo.png".to_string(),
            "photo-2.png".to_string(),
            "photo-3.png".to_string(),
            "photo-4.png".to_string(),
            "photo-2-2.png".to_string(),
        ];

        assert_eq!(zip_entry_names(&photos), expected);
        assert_eq!(zip_entry_names(&photos), expected);
        for name in zip_entry_names(&photos) {
            assert!(!name.starts_with('/'));
            assert!(!name.contains('\\'));
            assert!(!name
                .split('/')
                .any(|segment| segment.is_empty() || segment == ".."));
        }
    }

    #[test]
    fn upgrade_attempt_ordering_fences_stale_generations_and_jobs() {
        let current = UpgradeCurrentRow {
            object_path: "upgrades/attempts/job-new-4.json".to_string(),
            job_id: "job-new".to_string(),
            generation: 4,
            job_created_at: "2026-01-02T00:00:00Z".to_string(),
        };
        assert_eq!(
            upgrade_attempt_ordering("job-new", 3, &current.job_created_at, &current),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            upgrade_attempt_ordering("job-new", 5, &current.job_created_at, &current),
            std::cmp::Ordering::Greater
        );
        assert_eq!(
            upgrade_attempt_ordering("job-old", 99, "2026-01-01T00:00:00Z", &current),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            upgrade_attempt_ordering("job-newer", 0, "2026-01-03T00:00:00Z", &current),
            std::cmp::Ordering::Greater
        );
    }

    #[test]
    fn local_zip_writes_photo_entries() {
        let root =
            std::env::temp_dir().join(format!("oneimg-local-zip-test-{}", uuid::Uuid::new_v4()));
        let upload_dir = root.join("uploads");
        let output_path = root.join("exports/test.zip");
        std::fs::create_dir_all(&upload_dir).unwrap();
        std::fs::write(upload_dir.join("photo.txt"), b"photo bytes").unwrap();
        let photo = Photo {
            id: "photo-1".to_string(),
            user_id: "user-1".to_string(),
            album_id: None,
            filename: "photo.txt".to_string(),
            path: "photo.txt".to_string(),
            thumbnail_path: None,
            mime: "text/plain".to_string(),
            size: 11,
            width: None,
            height: None,
            created_at: "2026-01-01T00:00:00Z".to_string(),
        };

        write_local_zip(&upload_dir, &output_path, &[photo]).unwrap();

        let mut archive = zip::ZipArchive::new(File::open(&output_path).unwrap()).unwrap();
        let mut entry = archive.by_name("photo.txt").unwrap();
        let mut content = String::new();
        entry.read_to_string(&mut content).unwrap();
        assert_eq!(content, "photo bytes");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn local_zip_sanitizes_and_deduplicates_entries() {
        let root = std::env::temp_dir().join(format!(
            "oneimg-local-zip-names-test-{}",
            uuid::Uuid::new_v4()
        ));
        let upload_dir = root.join("uploads");
        let output_path = root.join("exports/test.zip");
        std::fs::create_dir_all(&upload_dir).unwrap();
        for (path, contents) in [
            ("one.txt", "first"),
            ("two.txt", "second"),
            ("three.txt", "third"),
        ] {
            std::fs::write(upload_dir.join(path), contents).unwrap();
        }
        let photos = vec![
            photo_for_zip("1", "../photo.txt", "one.txt"),
            photo_for_zip("2", "/tmp/photo.txt", "two.txt"),
            photo_for_zip("3", "photo.txt", "three.txt"),
        ];

        write_local_zip(&upload_dir, &output_path, &photos).unwrap();

        let mut archive = zip::ZipArchive::new(File::open(&output_path).unwrap()).unwrap();
        for (name, expected) in [
            ("photo.txt", "first"),
            ("photo-2.txt", "second"),
            ("photo-3.txt", "third"),
        ] {
            let mut entry = archive.by_name(name).unwrap();
            let mut content = String::new();
            entry.read_to_string(&mut content).unwrap();
            assert_eq!(content, expected);
        }
        assert!(archive.by_name("../photo.txt").is_err());
        assert!(archive.by_name("/tmp/photo.txt").is_err());
        drop(archive);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn remote_zip_uses_the_same_safe_entry_names() {
        let root = std::env::temp_dir().join(format!(
            "oneimg-remote-zip-names-test-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let output_path = root.join("remote.zip");
        let photos = vec![
            photo_for_zip("1", "../photo.txt", "one.txt"),
            photo_for_zip("2", "/tmp/photo.txt", "two.txt"),
            photo_for_zip("3", "photo.txt", "three.txt"),
        ];
        let writer_path = output_path.clone();

        write_remote_zip_with(
            &photos,
            Duration::from_secs(1),
            |path| async move { Ok(format!("bytes:{path}").into_bytes()) },
            move || File::create(writer_path).map_err(AppError::from),
        )
        .await
        .unwrap();

        let mut archive = zip::ZipArchive::new(File::open(&output_path).unwrap()).unwrap();
        for (name, path) in [
            ("photo.txt", "one.txt"),
            ("photo-2.txt", "two.txt"),
            ("photo-3.txt", "three.txt"),
        ] {
            let mut entry = archive.by_name(name).unwrap();
            let mut content = String::new();
            entry.read_to_string(&mut content).unwrap();
            assert_eq!(content, format!("bytes:{path}"));
        }
        drop(archive);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn remote_zip_writer_errors_are_returned() {
        let photos = vec![photo_for_zip("1", "photo.txt", "photo.txt")];

        let result = write_remote_zip_with(
            &photos,
            Duration::from_secs(1),
            |_| async { Ok::<Vec<u8>, AppError>(Vec::new()) },
            || -> Result<File, AppError> { Err(AppError::internal("writer failed")) },
        )
        .await;

        assert!(result.unwrap_err().to_string().contains("writer failed"));
    }

    #[tokio::test]
    async fn remote_zip_read_timeout_does_not_stick_the_worker() {
        let root = std::env::temp_dir().join(format!(
            "oneimg-remote-zip-timeout-test-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let output_path = root.join("remote.zip");
        let photos = vec![photo_for_zip("1", "photo.txt", "photo.txt")];
        let writer_path = output_path.clone();

        let result = tokio::time::timeout(
            Duration::from_secs(2),
            write_remote_zip_with(
                &photos,
                Duration::from_millis(20),
                |_| std::future::pending::<Result<Vec<u8>, AppError>>(),
                move || File::create(writer_path).map_err(AppError::from),
            ),
        )
        .await
        .expect("remote read timeout must release the worker");

        assert!(result.unwrap_err().to_string().contains("timed out"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn remote_operation_timeout_returns_an_error() {
        let result = remote_operation_with_timeout(
            "write",
            Duration::from_millis(20),
            std::future::pending::<Result<(), AppError>>(),
        )
        .await;

        assert!(result.unwrap_err().to_string().contains("timed out"));
    }

    #[tokio::test]
    async fn upgrade_cleanup_is_recorded_with_the_current_publish() {
        let pool = test_pool().await;
        let job = seed_upgrade_publish(&pool).await;

        assert!(
            publish_upgrade_current(&pool, &job, "upgrades/attempts/new-0.json")
                .await
                .unwrap()
        );

        let current = sqlx::query_as::<_, UpgradeCurrentRow>(
            "SELECT object_path, job_id, generation, job_created_at
             FROM upgrade_current WHERE id = 'current'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(current.object_path, "upgrades/attempts/new-0.json");
        assert_eq!(current.job_id, "new");
        let cleanup = cleanup_row(&pool, "old").await;
        assert_eq!(cleanup.object_path, "upgrades/attempts/old-7.json");
        assert_eq!(cleanup.generation, 7);
    }

    #[tokio::test]
    async fn upgrade_cleanup_failure_rolls_back_the_current_publish() {
        let pool = test_pool().await;
        let job = seed_upgrade_publish(&pool).await;
        sqlx::query("DROP TABLE worker_object_cleanup")
            .execute(&pool)
            .await
            .unwrap();

        assert!(
            publish_upgrade_current(&pool, &job, "upgrades/attempts/new-0.json")
                .await
                .is_err()
        );

        let current = sqlx::query_as::<_, UpgradeCurrentRow>(
            "SELECT object_path, job_id, generation, job_created_at
             FROM upgrade_current WHERE id = 'current'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(current.object_path, "upgrades/attempts/old-7.json");
        assert_eq!(current.job_id, "old");
    }

    #[tokio::test]
    async fn due_jobs_are_claimed_while_future_jobs_remain_queued() {
        let pool = test_pool().await;
        insert_job(
            &pool,
            "due",
            "upgrade_download",
            "queued",
            "{}",
            Some(PAST),
            None,
            None,
        )
        .await;
        insert_job(
            &pool,
            "future",
            "upgrade_download",
            "queued",
            "{}",
            Some(FUTURE),
            None,
            None,
        )
        .await;

        let claimed = claim_due_job(&pool, "owner-a", CURRENT, LEASE_EXPIRY)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(claimed.id, "due");
        assert_eq!(claimed.lease_owner, "owner-a");
        assert!(claim_due_job(&pool, "owner-b", CURRENT, LEASE_EXPIRY)
            .await
            .unwrap()
            .is_none());
        let future = job_row(&pool, "future").await;
        assert_eq!(future.0, "queued");
        assert_eq!(future.1.as_deref(), Some(FUTURE));
    }

    #[tokio::test]
    async fn future_auto_delete_is_persisted_without_sleeping() {
        let pool = test_pool().await;
        insert_job(
            &pool,
            "auto-future",
            "auto_delete_photo",
            "queued",
            r#"{"photo_id":"photo-1","delete_at":"2026-01-01T00:01:00Z"}"#,
            None,
            None,
            None,
        )
        .await;
        insert_job(
            &pool,
            "due",
            "upgrade_download",
            "queued",
            "{}",
            None,
            None,
            None,
        )
        .await;

        tokio::time::timeout(Duration::from_secs(2), async {
            prepare_scheduled_jobs(&pool).await.unwrap();
            let claimed = claim_due_job(&pool, "owner-a", CURRENT, LEASE_EXPIRY)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(claimed.id, "due");
            let scheduled = job_row(&pool, "auto-future").await;
            assert_eq!(scheduled.0, "queued");
            assert_eq!(scheduled.1.as_deref(), Some(FUTURE));
            assert!(claim_due_job(&pool, "owner-b", CURRENT, LEASE_EXPIRY)
                .await
                .unwrap()
                .is_none());
        })
        .await
        .expect("scheduled jobs must not sleep until delete_at");
    }

    #[tokio::test]
    async fn retention_preserves_missed_deadlines_and_prunes_finished_deletions() {
        let pool = test_pool().await;
        insert_photo(&pool, "photo-1", "user-1/photo.png", 12).await;
        for (id, payload) in [
            (
                "missed",
                r#"{"photo_id":"photo-1","delete_at":"2000-01-01T00:00:00Z"}"#,
            ),
            (
                "done",
                r#"{"photo_id":"gone","delete_at":"2000-01-01T00:00:00Z"}"#,
            ),
            ("invalid", "not-json"),
        ] {
            insert_job(
                &pool,
                id,
                "auto_delete_photo",
                "completed",
                payload,
                Some(PAST),
                None,
                None,
            )
            .await;
        }
        assert_eq!(
            delete_terminal_jobs_before(&pool, CURRENT).await.unwrap(),
            2
        );
        assert_eq!(job_row(&pool, "missed").await.0, "queued");
    }

    #[tokio::test]
    async fn completed_auto_delete_with_a_remaining_photo_is_requeued() {
        let pool = test_pool().await;
        insert_photo(&pool, "photo-1", "user-1/photo.png", 12).await;
        insert_job(
            &pool,
            "legacy-completed",
            "auto_delete_photo",
            "completed",
            r#"{"photo_id":"photo-1","delete_at":"2026-01-01T00:00:10Z"}"#,
            Some(CURRENT),
            None,
            None,
        )
        .await;

        requeue_missed_auto_deletes(&pool, CURRENT).await.unwrap();
        let row = job_row(&pool, "legacy-completed").await;
        assert_eq!(row.0, "queued");
        assert_eq!(row.1.as_deref(), Some(CURRENT));

        requeue_missed_auto_deletes(&pool, CURRENT).await.unwrap();
        assert_eq!(job_row(&pool, "legacy-completed").await.0, "queued");
    }

    #[tokio::test]
    async fn expired_lease_is_recovered_and_stale_owner_is_fenced() {
        let pool = test_pool().await;
        insert_job(
            &pool,
            "job",
            "upgrade_download",
            "running",
            "{}",
            Some(PAST),
            Some("old-owner"),
            Some(PAST),
        )
        .await;

        assert!(
            !finalize_job_at(&pool, "job", "old-owner", 0, "completed", CURRENT)
                .await
                .unwrap()
        );
        assert_eq!(recover_expired_leases_at(&pool, CURRENT).await.unwrap(), 1);
        let recovered = job_row(&pool, "job").await;
        assert_eq!(recovered.0, "queued");
        assert_eq!(recovered.2, None);
        assert_eq!(recovered.3, None);

        let claimed = claim_due_job(&pool, "new-owner", CURRENT, LEASE_EXPIRY)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(claimed.lease_owner, "new-owner");
        assert!(
            !finalize_job_at(&pool, "job", "old-owner", 0, "completed", CURRENT)
                .await
                .unwrap()
        );
        assert!(
            !heartbeat_lease_at(&pool, "job", "old-owner", 0, CURRENT, LEASE_EXPIRY)
                .await
                .unwrap()
        );
        assert_eq!(job_row(&pool, "job").await.0, "running");
        assert!(
            finalize_job_at(&pool, "job", "new-owner", 2, "completed", CURRENT)
                .await
                .unwrap()
        );
        let completed = job_row(&pool, "job").await;
        assert_eq!(completed.0, "completed");
        assert_eq!(completed.2, None);
        assert_eq!(completed.3, None);
    }

    #[tokio::test]
    async fn heartbeat_renews_only_the_current_unexpired_lease() {
        let pool = test_pool().await;
        insert_job(
            &pool,
            "job",
            "upgrade_download",
            "running",
            "{}",
            Some(PAST),
            Some("owner-a"),
            Some("2026-01-01T00:00:20Z"),
        )
        .await;

        assert!(
            heartbeat_lease_at(&pool, "job", "owner-a", 0, CURRENT, LEASE_EXPIRY)
                .await
                .unwrap()
        );
        assert_eq!(job_row(&pool, "job").await.3.as_deref(), Some(LEASE_EXPIRY));
        assert!(
            !heartbeat_lease_at(&pool, "job", "owner-b", 0, CURRENT, FUTURE)
                .await
                .unwrap()
        );
        assert!(
            !heartbeat_lease_at(&pool, "job", "owner-a", 0, FUTURE, FUTURE)
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn legacy_running_row_without_a_lease_is_requeued() {
        let pool = test_pool().await;
        insert_job(
            &pool,
            "legacy",
            "upgrade_download",
            "running",
            "{}",
            None,
            None,
            None,
        )
        .await;

        assert_eq!(recover_expired_leases_at(&pool, CURRENT).await.unwrap(), 1);
        let recovered = job_row(&pool, "legacy").await;
        assert_eq!(recovered.0, "queued");
        assert_eq!(recovered.2, None);
        assert_eq!(recovered.3, None);
    }

    #[tokio::test]
    async fn migration_keeps_legacy_future_auto_delete_pending() {
        let pool = empty_pool().await;
        sqlx::query(
            "CREATE TABLE jobs (
                id TEXT PRIMARY KEY NOT NULL,
                kind TEXT NOT NULL,
                status TEXT NOT NULL,
                payload TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                user_id TEXT
            )",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO jobs
             (id, user_id, kind, status, payload, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind("legacy-auto")
        .bind("user-1")
        .bind("auto_delete_photo")
        .bind("queued")
        .bind(r#"{"photo_id":"photo-1","delete_at":"2026-01-01T00:01:00Z"}"#)
        .bind(PAST)
        .bind(PAST)
        .execute(&pool)
        .await
        .unwrap();

        sqlx::raw_sql(include_str!("../migrations/0024_worker_leases.sql"))
            .execute(&pool)
            .await
            .unwrap();

        let migrated = job_row(&pool, "legacy-auto").await;
        assert_eq!(migrated.0, "queued");
        assert_eq!(migrated.1, None);
        prepare_scheduled_jobs(&pool).await.unwrap();
        let scheduled = job_row(&pool, "legacy-auto").await;
        assert_eq!(scheduled.1.as_deref(), Some(FUTURE));
        assert!(claim_due_job(&pool, "owner-a", CURRENT, LEASE_EXPIRY)
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn retry_generation_fences_the_previous_attempt() {
        let pool = test_pool().await;
        insert_job(
            &pool,
            "job",
            "upgrade_download",
            "running",
            "{}",
            Some(PAST),
            Some("old-owner"),
            Some(LEASE_EXPIRY),
        )
        .await;
        set_generation(&pool, "job", 7).await;

        assert!(requeue_job_at(&pool, "job", CURRENT).await.unwrap());
        let requeued = job_row(&pool, "job").await;
        assert_eq!(requeued.0, "queued");
        assert_eq!(requeued.1, None);
        assert_eq!(requeued.2, None);
        assert_eq!(requeued.3, None);
        assert_eq!(job_generation(&pool, "job").await, 8);
        assert!(
            !finalize_job_at(&pool, "job", "old-owner", 7, "completed", CURRENT)
                .await
                .unwrap()
        );

        prepare_scheduled_jobs(&pool).await.unwrap();
        let claimed = claim_due_job(&pool, "new-owner", CURRENT, LEASE_EXPIRY)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(claimed.generation, 9);
        assert!(
            !finalize_job_at(&pool, "job", "old-owner", 7, "completed", CURRENT)
                .await
                .unwrap()
        );
        assert!(finalize_job_at(
            &pool,
            "job",
            "new-owner",
            claimed.generation,
            "completed",
            CURRENT,
        )
        .await
        .unwrap());
    }

    #[tokio::test]
    async fn status_only_retry_is_defensively_fenced_before_reclaim() {
        let pool = test_pool().await;
        insert_job(
            &pool,
            "job",
            "upgrade_download",
            "running",
            "{}",
            Some(PAST),
            Some("old-owner"),
            Some(LEASE_EXPIRY),
        )
        .await;
        set_generation(&pool, "job", 4).await;
        sqlx::query("UPDATE jobs SET status = 'queued' WHERE id = 'job'")
            .execute(&pool)
            .await
            .unwrap();

        prepare_scheduled_jobs(&pool).await.unwrap();
        let requeued = job_row(&pool, "job").await;
        assert_eq!(requeued.0, "queued");
        assert_eq!(requeued.1.as_deref(), Some(PAST));
        assert_eq!(requeued.2, None);
        assert_eq!(requeued.3, None);
        assert_eq!(job_generation(&pool, "job").await, 5);
        assert!(
            !finalize_job_at(&pool, "job", "old-owner", 4, "completed", CURRENT)
                .await
                .unwrap()
        );
        let claimed = claim_due_job(&pool, "new-owner", CURRENT, LEASE_EXPIRY)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(claimed.generation, 6);
    }

    #[tokio::test]
    async fn terminal_retention_uses_parsed_timestamps() {
        let pool = test_pool().await;
        for id in ["old", "recent", "queued"] {
            insert_job(
                &pool,
                id,
                "upgrade_download",
                if id == "queued" {
                    "queued"
                } else {
                    "completed"
                },
                "{}",
                Some(PAST),
                None,
                None,
            )
            .await;
        }
        sqlx::query(
            "UPDATE jobs SET updated_at = '2025-12-31 23:59:59' WHERE id IN ('old', 'queued')",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("UPDATE jobs SET updated_at = ? WHERE id = 'recent'")
            .bind(FUTURE)
            .execute(&pool)
            .await
            .unwrap();

        assert_eq!(
            delete_terminal_jobs_before(&pool, CURRENT).await.unwrap(),
            1
        );
        let remaining = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM jobs")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(remaining, 2);
        assert_eq!(job_row(&pool, "recent").await.0, "completed");
        assert_eq!(job_row(&pool, "queued").await.0, "queued");
    }

    #[tokio::test]
    async fn restart_recovery_preserves_future_auto_delete() {
        let pool = test_pool().await;
        insert_job(
            &pool,
            "auto-future",
            "auto_delete_photo",
            "running",
            r#"{"photo_id":"photo-1","delete_at":"2026-01-01T00:01:00Z"}"#,
            None,
            Some("old-owner"),
            Some(PAST),
        )
        .await;
        insert_job(
            &pool,
            "queued-future",
            "upgrade_download",
            "queued",
            "{}",
            Some(FUTURE),
            None,
            None,
        )
        .await;

        assert_eq!(recover_expired_leases_at(&pool, CURRENT).await.unwrap(), 1);
        let recovered = job_row(&pool, "auto-future").await;
        assert_eq!(recovered.0, "queued");
        assert_eq!(recovered.1.as_deref(), Some(FUTURE));
        assert_eq!(recovered.2, None);
        assert_eq!(recovered.3, None);
        assert_eq!(job_generation(&pool, "auto-future").await, 1);
        let untouched = job_row(&pool, "queued-future").await;
        assert_eq!(untouched.0, "queued");
        assert_eq!(untouched.1.as_deref(), Some(FUTURE));
        assert_eq!(job_generation(&pool, "queued-future").await, 0);
        assert!(claim_due_job(&pool, "owner-a", CURRENT, LEASE_EXPIRY)
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn legacy_timestamp_formats_use_chronological_comparisons() {
        let pool = test_pool().await;
        insert_job(
            &pool,
            "due",
            "upgrade_download",
            "queued",
            "{}",
            Some("2026-01-01 00:00:05"),
            None,
            None,
        )
        .await;
        insert_job(
            &pool,
            "future",
            "upgrade_download",
            "queued",
            "{}",
            Some("2026-01-01T01:01:00+01:00"),
            None,
            None,
        )
        .await;
        insert_job(
            &pool,
            "legacy-running",
            "upgrade_download",
            "running",
            "{}",
            Some(PAST),
            Some("old-owner"),
            Some("2026-01-01 00:00:05"),
        )
        .await;

        let claimed = claim_due_job(&pool, "owner-a", CURRENT, LEASE_EXPIRY)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(claimed.id, "due");
        assert_eq!(job_row(&pool, "future").await.0, "queued");
        assert_eq!(recover_expired_leases_at(&pool, CURRENT).await.unwrap(), 1);
        assert_eq!(job_row(&pool, "legacy-running").await.0, "queued");
    }

    #[tokio::test]
    async fn cleanup_retry_does_not_release_quota_twice() {
        let pool = test_pool().await;
        insert_photo(&pool, "photo-1", "photo.txt", 12).await;
        insert_job(
            &pool,
            "job",
            "auto_delete_photo",
            "running",
            r#"{"photo_id":"photo-1"}"#,
            Some(PAST),
            Some("owner-a"),
            Some(LEASE_EXPIRY),
        )
        .await;
        let job = ClaimedJob {
            id: "job".to_string(),
            kind: "auto_delete_photo".to_string(),
            payload: r#"{"photo_id":"photo-1"}"#.to_string(),
            lease_owner: "owner-a".to_string(),
            generation: 0,
        };

        assert!(
            delete_photo_with_cleanup_at(&pool, &job, "photo-1", CURRENT)
                .await
                .unwrap()
        );
        assert_eq!(photo_count(&pool, "photo-1").await, 0);
        assert_eq!(used_bytes(&pool).await, 0);
        assert_eq!(cleanup_count_for_job(&pool, "job").await.unwrap(), 1);

        let row = cleanup_row(&pool, "job").await;
        let current_time = parse_timestamp(CURRENT).unwrap();
        assert!(
            !process_cleanup_row_with(&pool, &row, CURRENT, &current_time, failing_delete,)
                .await
                .unwrap()
        );
        assert_eq!(cleanup_count_for_job(&pool, "job").await.unwrap(), 1);
        let failed_row = cleanup_row(&pool, "job").await;
        assert_eq!(failed_row.attempts, 1);

        let retry_current = "2026-01-01T00:00:12Z";
        let retry_time = parse_timestamp(retry_current).unwrap();
        assert!(process_cleanup_row_with(
            &pool,
            &failed_row,
            retry_current,
            &retry_time,
            successful_delete,
        )
        .await
        .unwrap());
        assert_eq!(cleanup_count_for_job(&pool, "job").await.unwrap(), 0);
        assert!(
            !delete_photo_with_cleanup_at(&pool, &job, "photo-1", retry_current)
                .await
                .unwrap()
        );
        assert_eq!(used_bytes(&pool).await, 0);
    }

    #[tokio::test]
    async fn due_auto_delete_permanently_removes_a_photo_from_trash() {
        let pool = test_pool().await;
        insert_photo(&pool, "photo-1", "user-1/photo.png", 12).await;
        sqlx::query("UPDATE photos SET thumbnail_path = 'user-1/photo-thumb.png' WHERE id = ?")
            .bind("photo-1")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO photo_trash
             (id, user_id, album_id, filename, path, thumbnail_path, mime, size, width,
              height, created_at, deleted_at, deleted_by)
             SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size,
                    width, height, created_at, ?, 'admin-1'
             FROM photos WHERE id = 'photo-1'",
        )
        .bind(CURRENT)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO photo_trash_shares
             (id, photo_id, token, expires_at, created_at)
             VALUES ('share-1', 'photo-1', 'token', NULL, ?)",
        )
        .bind(PAST)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("DELETE FROM photos WHERE id = 'photo-1'")
            .execute(&pool)
            .await
            .unwrap();
        insert_job(
            &pool,
            "job",
            "auto_delete_photo",
            "running",
            r#"{"photo_id":"photo-1","delete_at":"2026-01-01T00:00:10Z"}"#,
            Some(CURRENT),
            Some("owner-a"),
            Some(LEASE_EXPIRY),
        )
        .await;
        let job = ClaimedJob {
            id: "job".to_string(),
            kind: "auto_delete_photo".to_string(),
            payload: r#"{"photo_id":"photo-1","delete_at":"2026-01-01T00:00:10Z"}"#.to_string(),
            lease_owner: "owner-a".to_string(),
            generation: 0,
        };

        assert!(
            delete_photo_with_cleanup_at(&pool, &job, "photo-1", CURRENT)
                .await
                .unwrap()
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM photo_trash WHERE id = 'photo-1'")
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM photo_trash_shares WHERE photo_id = 'photo-1'"
            )
            .fetch_one(&pool)
            .await
            .unwrap(),
            0
        );
        assert_eq!(used_bytes(&pool).await, 0);
        assert_eq!(cleanup_count_for_job(&pool, "job").await.unwrap(), 2);
    }

    #[tokio::test]
    async fn cleanup_record_failure_rolls_back_photo_and_quota() {
        let pool = test_pool().await;
        insert_photo(&pool, "photo-1", "photo.txt", 12).await;
        insert_job(
            &pool,
            "job",
            "auto_delete_photo",
            "running",
            r#"{"photo_id":"photo-1"}"#,
            Some(PAST),
            Some("owner-a"),
            Some(LEASE_EXPIRY),
        )
        .await;
        let job = ClaimedJob {
            id: "job".to_string(),
            kind: "auto_delete_photo".to_string(),
            payload: r#"{"photo_id":"photo-1"}"#.to_string(),
            lease_owner: "owner-a".to_string(),
            generation: 0,
        };
        sqlx::query("DROP TABLE worker_object_cleanup")
            .execute(&pool)
            .await
            .unwrap();

        assert!(
            delete_photo_with_cleanup_at(&pool, &job, "photo-1", CURRENT)
                .await
                .is_err()
        );
        assert_eq!(photo_count(&pool, "photo-1").await, 1);
        assert_eq!(used_bytes(&pool).await, 12);
    }

    #[tokio::test]
    async fn lease_loss_cancels_execution_without_finalizing() {
        let pool = test_pool().await;
        insert_job(
            &pool,
            "job",
            "upgrade_download",
            "running",
            "{}",
            Some(PAST),
            Some("owner-a"),
            Some("2999-01-01T00:00:00Z"),
        )
        .await;
        let job = ClaimedJob {
            id: "job".to_string(),
            kind: "upgrade_download".to_string(),
            payload: "{}".to_string(),
            lease_owner: "owner-a".to_string(),
            generation: 0,
        };
        let dropped = Arc::new(AtomicBool::new(false));
        let execution = {
            let dropped = dropped.clone();
            async move {
                let _guard = DropFlag(dropped);
                std::future::pending::<Result<(), AppError>>().await
            }
        };
        let updater_pool = pool.clone();
        let updater = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            sqlx::query("UPDATE jobs SET lease_owner = 'new-owner' WHERE id = 'job'")
                .execute(&updater_pool)
                .await
                .unwrap();
        });

        let outcome = drive_with_heartbeat(execution, &pool, &job, Duration::from_millis(50)).await;
        updater.await.unwrap();

        assert!(outcome.is_none());
        assert!(dropped.load(Ordering::SeqCst));
        let row = job_row(&pool, "job").await;
        assert_eq!(row.0, "running");
        assert_eq!(row.2.as_deref(), Some("new-owner"));
    }

    #[tokio::test]
    async fn heartbeat_runs_while_remote_zip_compression_is_blocked() {
        let pool = test_pool().await;
        insert_job(
            &pool,
            "job",
            "upgrade_download",
            "running",
            "{}",
            Some(PAST),
            Some("owner-a"),
            Some("2999-01-01T00:00:00Z"),
        )
        .await;
        let job = ClaimedJob {
            id: "job".to_string(),
            kind: "upgrade_download".to_string(),
            payload: "{}".to_string(),
            lease_owner: "owner-a".to_string(),
            generation: 0,
        };
        let started = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let writer_started = started.clone();
        let writer_release = release.clone();
        let execution_pool = pool.clone();
        let task = tokio::spawn(async move {
            let photos = vec![photo_for_zip("1", "photo.txt", "photo.txt")];
            let execution = write_remote_zip_with(
                &photos,
                Duration::from_secs(2),
                |_| async { Ok::<Vec<u8>, AppError>(b"photo bytes".to_vec()) },
                move || {
                    Ok(GatedWriter {
                        inner: Cursor::new(Vec::new()),
                        started: writer_started,
                        release: writer_release,
                    })
                },
            );
            drive_with_heartbeat(execution, &execution_pool, &job, Duration::from_millis(20)).await
        });

        tokio::time::timeout(Duration::from_secs(2), async {
            while !started.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("blocking ZIP writer did not start");
        let sentinel = "2998-01-01T00:00:00Z";
        sqlx::query("UPDATE jobs SET lease_expires_at = ? WHERE id = 'job'")
            .bind(sentinel)
            .execute(&pool)
            .await
            .unwrap();
        let heartbeat_observed = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if job_row(&pool, "job").await.3.as_deref() != Some(sentinel) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .is_ok();

        release.store(true, Ordering::SeqCst);
        let outcome = tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("ZIP writer did not finish after being released");
        assert!(
            heartbeat_observed,
            "heartbeat did not run while the ZIP writer was blocked"
        );
        assert!(matches!(outcome.unwrap(), Some(Ok(()))));
    }

    #[tokio::test]
    async fn concurrent_claims_have_a_single_owner() {
        install_default_drivers();
        let path = std::env::temp_dir().join(format!(
            "oneimg-concurrent-claim-test-{}.db",
            uuid::Uuid::new_v4()
        ));
        std::fs::File::create(&path).unwrap();
        let pool = AnyPoolOptions::new()
            .max_connections(4)
            .connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        insert_job(
            &pool,
            "job",
            "upgrade_download",
            "queued",
            "{}",
            Some(PAST),
            None,
            None,
        )
        .await;

        let mut tasks = Vec::new();
        for index in 0..4 {
            let pool = pool.clone();
            tasks.push(tokio::spawn(async move {
                claim_due_job(&pool, &format!("owner-{index}"), CURRENT, LEASE_EXPIRY).await
            }));
        }
        let mut owners = Vec::new();
        for task in tasks {
            if let Some(job) = task.await.unwrap().unwrap() {
                owners.push(job.lease_owner);
            }
        }

        assert_eq!(owners.len(), 1);
        assert_eq!(job_row(&pool, "job").await.0, "running");
        pool.close().await;
        std::fs::remove_file(path).unwrap();
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::{
        cleanup_orphan_objects_at, decode_referenced_blob, finalize_failed_export_at, ClaimedJob,
    };
    use crate::config::Config;
    use crate::db::connect_pool;
    use crate::storage::Storage;
    use sqlx::any::{install_default_drivers, AnyPoolOptions};
    use std::time::Duration;

    #[tokio::test]
    async fn failed_export_job_and_user_visible_export_transition_together() {
        install_default_drivers();
        let pool = AnyPoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO users (id, email, name, password_hash, role, created_at)
             VALUES ('user-1', 'user-1@example.com', 'User', 'hash', 'user',
                     '2026-01-01T00:00:00Z')",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO jobs
             (id, user_id, kind, status, payload, created_at, updated_at, run_at,
              lease_owner, lease_expires_at, generation)
             VALUES ('job-1', 'user-1', 'photo_export', 'running',
                     '{\"export_id\":\"export-1\"}', '2026-01-01T00:00:00Z',
                     '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z',
                     'owner', '2026-01-01T00:01:00Z', 1)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO photo_exports
             (id, user_id, format, status, file_path, error, created_at, updated_at)
             VALUES ('export-1', 'user-1', 'zip', 'queued', NULL, NULL,
                     '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let job = ClaimedJob {
            id: "job-1".to_string(),
            kind: "photo_export".to_string(),
            payload: r#"{"export_id":"export-1"}"#.to_string(),
            lease_owner: "owner".to_string(),
            generation: 1,
        };

        assert!(finalize_failed_export_at(
            &pool,
            &job,
            "source photo is missing",
            "2026-01-01T00:00:10Z",
        )
        .await
        .unwrap());
        let (job_status, export_status, error) = sqlx::query_as::<_, (String, String, String)>(
            "SELECT jobs.status, photo_exports.status, photo_exports.error
             FROM jobs, photo_exports WHERE jobs.id = 'job-1' AND photo_exports.id = 'export-1'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(job_status, "failed");
        assert_eq!(export_status, "failed");
        assert_eq!(error, "source photo is missing");
    }

    #[tokio::test]
    async fn orphan_cleanup_removes_only_old_unreferenced_local_files() {
        install_default_drivers();
        let pool = AnyPoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO users (id, email, name, password_hash, role, created_at)
             VALUES ('user-1', 'user-1@example.com', 'User', 'hash', 'user',
                     '2026-01-01T00:00:00Z')",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO photos
             (id, user_id, album_id, filename, path, thumbnail_path, mime, size, width,
              height, created_at)
             VALUES ('photo-1', 'user-1', NULL, 'photo.png', 'user-1/photo.png', NULL,
                     'image/png', 11, 1, 1, '2026-01-01T00:00:00Z')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let upload_dir =
            std::env::temp_dir().join(format!("oneimg-orphans-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(upload_dir.join("user-1")).unwrap();
        std::fs::write(upload_dir.join("user-1/photo.png"), b"image-bytes").unwrap();
        std::fs::write(upload_dir.join("user-1/orphan.png"), b"orphan").unwrap();
        let config = Config {
            bind_addr: "127.0.0.1:0".to_string(),
            database_url: "sqlite::memory:".to_string(),
            redis_url: None,
            upload_dir: upload_dir.clone(),
            public_base_url: "http://127.0.0.1".to_string(),
            cors_origins: vec![],
            trusted_proxies: vec![],
            album_grant_ttl_seconds: 900,
            rate_limit_per_minute: 0,
            license_mode: "local".to_string(),
            version: "test".to_string(),
            brand: "test".to_string(),
        };
        let storage = Storage::from_config(&config).unwrap();

        let removed =
            cleanup_orphan_objects_at(&pool, &storage, &upload_dir, "2030-01-01T00:00:00Z", 86_400)
                .await
                .unwrap();
        assert_eq!(removed, vec!["user-1/orphan.png"]);
        assert!(upload_dir.join("user-1/photo.png").exists());
        assert!(!upload_dir.join("user-1/orphan.png").exists());
        std::fs::remove_dir_all(upload_dir).unwrap();
    }

    #[test]
    fn referenced_blob_paths_require_valid_utf8() {
        assert_eq!(
            decode_referenced_blob(b"user-1/photo.png".to_vec()).unwrap(),
            "user-1/photo.png"
        );
        let error = decode_referenced_blob(vec![0xff, 0xfe]).unwrap_err();
        assert!(error.to_string().contains("not valid UTF-8"));
    }

    #[tokio::test]
    async fn orphan_cleanup_keeps_files_restored_while_a_scan_is_running() {
        install_default_drivers();
        let root =
            std::env::temp_dir().join(format!("oneimg-orphans-{}", uuid::Uuid::new_v4().simple()));
        let upload_dir = root.join("uploads");
        std::fs::create_dir_all(upload_dir.join("user-1")).unwrap();
        let database_path = root.join("oneimg.sqlite");
        let pool = connect_pool(&format!("sqlite://{}?mode=rwc", database_path.display()), 4)
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO users (id, email, name, password_hash, role, created_at)
             VALUES ('user-1', 'user-1@example.com', 'User', 'hash', 'user',
                     '2026-01-01T00:00:00Z')",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "WITH RECURSIVE sequence(value) AS (
                 SELECT 1
                 UNION ALL
                 SELECT value + 1 FROM sequence WHERE value < 40000
             )
             INSERT INTO photos
             (id, user_id, album_id, filename, path, thumbnail_path, mime, size, width,
              height, created_at)
             SELECT 'bulk-' || value, 'user-1', NULL, 'bulk.png',
                    printf('bulk/%0400d.png', value), NULL, 'image/png', 1, 1, 1,
                    '2026-01-01T00:00:00Z'
             FROM sequence",
        )
        .execute(&pool)
        .await
        .unwrap();

        let original = "user-1/restored.png";
        let thumbnail = "user-1/restored-thumb.png";
        let original_bytes = b"original image";
        let thumbnail_bytes = b"thumbnail image";
        std::fs::write(upload_dir.join(original), original_bytes).unwrap();
        std::fs::write(upload_dir.join(thumbnail), thumbnail_bytes).unwrap();
        sqlx::query(
            "INSERT INTO photo_trash
             (id, user_id, album_id, filename, path, thumbnail_path, mime, size, width,
              height, created_at, deleted_at, deleted_by)
             VALUES ('restored', 'user-1', NULL, 'restored.png', ?, ?, 'image/png', 14,
                     1, 1, '2026-01-01T00:00:00Z', '2026-01-02T00:00:00Z', 'user-1')",
        )
        .bind(original)
        .bind(thumbnail)
        .execute(&pool)
        .await
        .unwrap();
        let config = Config {
            bind_addr: "127.0.0.1:0".to_string(),
            database_url: format!("sqlite://{}", database_path.display()),
            redis_url: None,
            upload_dir: upload_dir.clone(),
            public_base_url: "http://127.0.0.1".to_string(),
            cors_origins: vec![],
            trusted_proxies: vec![],
            album_grant_ttl_seconds: 900,
            rate_limit_per_minute: 0,
            license_mode: "local".to_string(),
            version: "test".to_string(),
            brand: "test".to_string(),
        };
        let storage = Storage::from_config(&config).unwrap();

        let mut restore = crate::db::begin_write(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO photos
             (id, user_id, album_id, filename, path, thumbnail_path, mime, size, width,
              height, created_at)
             VALUES ('restored', 'user-1', NULL, 'restored.png', ?, ?, 'image/png', 14,
                     1, 1, '2026-01-01T00:00:00Z')",
        )
        .bind(original)
        .bind(thumbnail)
        .execute(&mut *restore)
        .await
        .unwrap();
        sqlx::query("DELETE FROM photo_trash WHERE id = 'restored'")
            .execute(&mut *restore)
            .await
            .unwrap();

        let cleanup_pool = pool.clone();
        let cleanup_storage = storage.clone();
        let cleanup_dir = upload_dir.clone();
        let cleanup = tokio::spawn(async move {
            cleanup_orphan_objects_at(
                &cleanup_pool,
                &cleanup_storage,
                &cleanup_dir,
                "2030-01-01T00:00:00Z",
                86_400,
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(5)).await;
        restore.commit().await.unwrap();

        let removed = cleanup.await.unwrap().unwrap();
        assert!(
            removed.is_empty(),
            "a restored photo was mistaken for an orphan: {removed:?}"
        );
        assert_eq!(
            std::fs::read(upload_dir.join(original)).unwrap(),
            original_bytes
        );
        assert_eq!(
            std::fs::read(upload_dir.join(thumbnail)).unwrap(),
            thumbnail_bytes
        );
        let (in_library, in_trash) = sqlx::query_as::<_, (i64, i64)>(
            "SELECT
                 (SELECT COUNT(*) FROM photos WHERE id = 'restored'),
                 (SELECT COUNT(*) FROM photo_trash WHERE id = 'restored')",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((in_library, in_trash), (1, 0));

        pool.close().await;
        std::fs::remove_dir_all(root).unwrap();
    }
}
