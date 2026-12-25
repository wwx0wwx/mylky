use crate::error::AppError;
use crate::models::{AiDriver, AiTask, Job, Photo, ScanDriver};
use crate::state::AppState;
use serde_json::Value;
use sqlx::FromRow;
use std::fs::File;
use std::io::Write;
use std::path::Path;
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
        "auto_delete_photo" => complete_auto_delete(state, &job.payload).await,
        "scan_photo" => complete_scan_task(state, &job.payload).await,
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
    let task = sqlx::query_as::<_, AiTask>(
        "SELECT id, user_id, photo_id, kind, status, result, created_at, updated_at
         FROM ai_tasks WHERE id = ?",
    )
    .bind(task_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("AI task not found"))?;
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
        "UPDATE ai_tasks SET status = 'completed', result = ?, updated_at = ? WHERE id = ?",
    )
    .bind(result)
    .bind(now())
    .bind(task_id)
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
            .await?;
    let Some(export) = export else {
        return Ok(());
    };
    let photos = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE user_id = ? ORDER BY created_at ASC",
    )
    .bind(&export.user_id)
    .fetch_all(&state.pool)
    .await?;
    let relative_path = format!("exports/{}.zip", export.id);
    write_zip_archive(state, &relative_path, &photos).await?;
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

async fn write_zip_archive(
    state: &AppState,
    relative_path: &str,
    photos: &[Photo],
) -> Result<(), AppError> {
    let storage_driver =
        std::env::var("ONEIMG_STORAGE_DRIVER").unwrap_or_else(|_| "local".to_string());
    if storage_driver == "local" {
        let output_path = state.config.upload_dir.join(relative_path);
        let upload_dir = state.config.upload_dir.clone();
        let photos = photos.to_vec();
        tokio::task::spawn_blocking(move || write_local_zip(&upload_dir, &output_path, &photos))
            .await
            .map_err(|error| AppError::internal(error.to_string()))??;
        return Ok(());
    }

    let temp_path =
        std::env::temp_dir().join(format!("oneimg-export-{}.zip", uuid::Uuid::new_v4()));
    let write_result = write_remote_zip(state, &temp_path, photos).await;
    if write_result.is_err() {
        let _ = tokio::fs::remove_file(&temp_path).await;
        return write_result;
    }
    let upload_result = state.storage.write_file(relative_path, &temp_path).await;
    let _ = tokio::fs::remove_file(&temp_path).await;
    upload_result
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
    for photo in photos {
        let mut input = File::open(upload_dir.join(&photo.path))?;
        zip.start_file(&photo.filename, options)
            .map_err(|error| AppError::internal(error.to_string()))?;
        std::io::copy(&mut input, &mut zip)?;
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
    let output = File::create(temp_path)?;
    let mut zip = ZipWriter::new(output);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for photo in photos {
        let bytes = state.storage.read(&photo.path).await?;
        zip.start_file(&photo.filename, options)
            .map_err(|error| AppError::internal(error.to_string()))?;
        zip.write_all(&bytes)?;
    }
    zip.finish()
        .map_err(|error| AppError::internal(error.to_string()))?;
    Ok(())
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
    let body = serde_json::to_vec_pretty(&manifest)
        .map_err(|error| AppError::internal(error.to_string()))?;
    state.storage.write(relative_path, body).await?;
    Ok(())
}

async fn complete_auto_delete(state: &AppState, payload: &str) -> Result<(), AppError> {
    let payload: Value = serde_json::from_str(payload).unwrap_or(Value::Null);
    let photo_id = payload
        .get("photo_id")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("auto-delete photo id is missing"))?;
    if let Some(delete_at) = payload.get("delete_at").and_then(Value::as_str) {
        if let Ok(target) = chrono::DateTime::parse_from_rfc3339(delete_at) {
            let wait = target.with_timezone(&chrono::Utc) - chrono::Utc::now();
            if let Ok(duration) = wait.to_std() {
                tokio::time::sleep(duration).await;
            }
        }
    }
    let photo = sqlx::query_as::<_, Photo>(
        "SELECT id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at
         FROM photos WHERE id = ?",
    )
    .bind(photo_id)
    .fetch_optional(&state.pool)
    .await?;
    let Some(photo) = photo else {
        return Ok(());
    };
    sqlx::query("DELETE FROM photos WHERE id = ?")
        .bind(&photo.id)
        .execute(&state.pool)
        .await?;
    let _ = state.storage.delete(&photo.path).await;
    if let Some(thumbnail_path) = &photo.thumbnail_path {
        let _ = state.storage.delete(thumbnail_path).await;
    }
    let capacity_sql = if state.config.database_url.starts_with("mysql://")
        || state.config.database_url.starts_with("mariadb://")
    {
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
        .bind(now())
        .bind(&photo.user_id)
        .execute(&state.pool)
        .await?;
    Ok(())
}

async fn complete_scan_task(state: &AppState, payload: &str) -> Result<(), AppError> {
    let payload: Value = serde_json::from_str(payload).unwrap_or(Value::Null);
    let task_id = payload
        .get("task_id")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("scan task id is missing"))?;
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
        "UPDATE scan_tasks SET status = 'completed', result = ?, updated_at = ? WHERE id = ?",
    )
    .bind(result)
    .bind(now())
    .bind(task_id)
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
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

#[cfg(test)]
mod tests {
    use super::{base64_encode, write_local_zip};
    use crate::models::Photo;
    use std::fs::File;
    use std::io::Read;

    #[test]
    fn base64_encodes_with_padding() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"hello"), "aGVsbG8=");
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
}
