use crate::error::AppError;
use crate::models::{Job, Photo};
use crate::state::AppState;
use serde_json::Value;
use sqlx::FromRow;
use std::io::{Cursor, Write};
use std::time::Duration;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

#[derive(Debug, FromRow)]
struct ExportRow {
    id: String,
    user_id: String,
}

pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        loop {
            if let Err(error) = tick(&state).await {
                tracing::error!(%error, "worker tick failed");
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
}

async fn tick(state: &AppState) -> Result<(), AppError> {
    let job = sqlx::query_as::<_, Job>(
        "SELECT id, user_id, kind, status, payload, created_at, updated_at
         FROM jobs WHERE status = 'queued' ORDER BY created_at ASC LIMIT 1",
    )
    .fetch_optional(&state.pool)
    .await?;
    let Some(job) = job else {
        return Ok(());
    };
    sqlx::query("UPDATE jobs SET status = 'running', updated_at = ? WHERE id = ?")
        .bind(now())
        .bind(&job.id)
        .execute(&state.pool)
        .await?;
    let result = match job.kind.as_str() {
        "ai_task" => complete_ai_task(state, &job.payload).await,
        "photo_export" => complete_photo_export(state, &job).await,
        "upgrade_download" => complete_upgrade_download(state, &job.payload).await,
        _ => Ok(()),
    };
    let status = if result.is_ok() {
        "completed"
    } else {
        "failed"
    };
    sqlx::query("UPDATE jobs SET status = ?, updated_at = ? WHERE id = ?")
        .bind(status)
        .bind(now())
        .bind(&job.id)
        .execute(&state.pool)
        .await?;
    result
}

async fn complete_ai_task(state: &AppState, payload: &str) -> Result<(), AppError> {
    let payload: Value = serde_json::from_str(payload).unwrap_or(Value::Null);
    let task_id = payload
        .get("task_id")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("AI task id is missing"))?;
    sqlx::query(
        "UPDATE ai_tasks SET status = 'completed', result = ?, updated_at = ? WHERE id = ?",
    )
    .bind(r#"{"message":"AI task completed by OneimgPro worker"}"#)
    .bind(now())
    .bind(task_id)
    .execute(&state.pool)
    .await?;
    Ok(())
}

async fn complete_photo_export(state: &AppState, job: &Job) -> Result<(), AppError> {
    let payload: Value = serde_json::from_str(&job.payload).unwrap_or(Value::Null);
    let export_id = payload
        .get("export_id")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("export id is missing"))?;
    let export =
        sqlx::query_as::<_, ExportRow>("SELECT id, user_id FROM photo_exports WHERE id = ?")
            .bind(export_id)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(|| AppError::not_found("export not found"))?;
    let photos = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE user_id = ? ORDER BY created_at ASC",
    )
    .bind(&export.user_id)
    .fetch_all(&state.pool)
    .await?;
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for photo in photos {
        let bytes = tokio::fs::read(state.config.upload_dir.join(&photo.path)).await?;
        zip.start_file(&photo.filename, options)
            .map_err(|error| AppError::internal(error.to_string()))?;
        zip.write_all(&bytes)?;
    }
    let archive = zip
        .finish()
        .map_err(|error| AppError::internal(error.to_string()))?
        .into_inner();
    let relative_path = format!("exports/{}.zip", export.id);
    let full_path = state.config.upload_dir.join(&relative_path);
    if let Some(parent) = full_path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    tokio::fs::write(&full_path, archive).await?;
    sqlx::query(
        "UPDATE photo_exports
         SET status = 'completed', file_path = ?, updated_at = ?
         WHERE id = ?",
    )
    .bind(&relative_path)
    .bind(now())
    .bind(&export.id)
    .execute(&state.pool)
    .await?;
    Ok(())
}

async fn complete_upgrade_download(state: &AppState, payload: &str) -> Result<(), AppError> {
    let payload: Value = serde_json::from_str(payload).unwrap_or(Value::Null);
    let version = payload
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("2.5.2");
    let manifest = serde_json::json!({
        "brand": state.config.brand,
        "version": version,
        "downloaded_at": now(),
        "license_mode": state.config.license_mode
    });
    let relative_path = "upgrades/current.json";
    let full_path = state.config.upload_dir.join(relative_path);
    if let Some(parent) = full_path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let body = serde_json::to_vec_pretty(&manifest)
        .map_err(|error| AppError::internal(error.to_string()))?;
    tokio::fs::write(&full_path, body).await?;
    Ok(())
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}
