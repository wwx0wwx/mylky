use crate::config::Config;
use crate::error::AppError;
use opendal::{services, Operator};
use std::path::Path;
use tokio::io::AsyncReadExt;

pub fn is_safe_storage_key(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.contains('\0')
        && path
            .split('/')
            .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

fn required_env(name: &str) -> Result<String, AppError> {
    std::env::var(name).map_err(|_| AppError::bad_request(format!("{name} is required")))
}

fn optional_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

#[derive(Clone)]
pub struct Storage {
    operator: Operator,
}

impl Storage {
    pub fn from_config(config: &Config) -> Result<Self, AppError> {
        let driver = std::env::var("ONEIMG_STORAGE_DRIVER").unwrap_or_else(|_| "local".to_string());
        let operator = match driver.as_str() {
            "s3" => {
                let bucket = required_env("ONEIMG_S3_BUCKET")?;
                let region =
                    std::env::var("ONEIMG_S3_REGION").unwrap_or_else(|_| "us-east-1".to_string());
                let endpoint = required_env("ONEIMG_S3_ENDPOINT")?;
                let access_key_id = required_env("ONEIMG_S3_ACCESS_KEY_ID")?;
                let secret_access_key = required_env("ONEIMG_S3_SECRET_ACCESS_KEY")?;
                let builder = services::S3::default()
                    .bucket(&bucket)
                    .region(&region)
                    .endpoint(&endpoint)
                    .access_key_id(&access_key_id)
                    .secret_access_key(&secret_access_key);
                Operator::new(builder)
                    .map_err(|error| AppError::internal(error.to_string()))?
                    .finish()
            }
            "qiniu" => {
                let bucket = required_env("ONEIMG_QINIU_BUCKET")?;
                let region =
                    optional_env("ONEIMG_QINIU_REGION").unwrap_or_else(|| "us-east-1".to_string());
                let endpoint = required_env("ONEIMG_QINIU_ENDPOINT")?;
                let access_key_id = required_env("ONEIMG_QINIU_ACCESS_KEY_ID")?;
                let secret_access_key = required_env("ONEIMG_QINIU_SECRET_ACCESS_KEY")?;
                let builder = services::S3::default()
                    .bucket(&bucket)
                    .region(&region)
                    .endpoint(&endpoint)
                    .access_key_id(&access_key_id)
                    .secret_access_key(&secret_access_key);
                Operator::new(builder)
                    .map_err(|error| AppError::internal(error.to_string()))?
                    .finish()
            }
            "dogecloud" => {
                let bucket = required_env("ONEIMG_DOGECLOUD_BUCKET")?;
                let region = optional_env("ONEIMG_DOGECLOUD_REGION")
                    .unwrap_or_else(|| "us-east-1".to_string());
                let endpoint = required_env("ONEIMG_DOGECLOUD_ENDPOINT")?;
                let access_key_id = required_env("ONEIMG_DOGECLOUD_ACCESS_KEY_ID")?;
                let secret_access_key = required_env("ONEIMG_DOGECLOUD_SECRET_ACCESS_KEY")?;
                let builder = services::S3::default()
                    .bucket(&bucket)
                    .region(&region)
                    .endpoint(&endpoint)
                    .access_key_id(&access_key_id)
                    .secret_access_key(&secret_access_key);
                Operator::new(builder)
                    .map_err(|error| AppError::internal(error.to_string()))?
                    .finish()
            }
            "oss" => {
                let bucket = required_env("ONEIMG_OSS_BUCKET")?;
                let endpoint = required_env("ONEIMG_OSS_ENDPOINT")?;
                let access_key_id = required_env("ONEIMG_OSS_ACCESS_KEY_ID")?;
                let access_key_secret = required_env("ONEIMG_OSS_ACCESS_KEY_SECRET")?;
                let mut builder = services::Oss::default()
                    .bucket(&bucket)
                    .endpoint(&endpoint)
                    .access_key_id(&access_key_id)
                    .access_key_secret(&access_key_secret);
                if let Some(root) = optional_env("ONEIMG_OSS_ROOT") {
                    builder = builder.root(&root);
                }
                Operator::new(builder)
                    .map_err(|error| AppError::internal(error.to_string()))?
                    .finish()
            }
            "cos" => {
                let bucket = required_env("ONEIMG_COS_BUCKET")?;
                let endpoint = required_env("ONEIMG_COS_ENDPOINT")?;
                let secret_id = required_env("ONEIMG_COS_SECRET_ID")?;
                let secret_key = required_env("ONEIMG_COS_SECRET_KEY")?;
                let mut builder = services::Cos::default()
                    .bucket(&bucket)
                    .endpoint(&endpoint)
                    .secret_id(&secret_id)
                    .secret_key(&secret_key);
                if let Some(root) = optional_env("ONEIMG_COS_ROOT") {
                    builder = builder.root(&root);
                }
                Operator::new(builder)
                    .map_err(|error| AppError::internal(error.to_string()))?
                    .finish()
            }
            "upyun" => {
                let bucket = required_env("ONEIMG_UPYUN_BUCKET")?;
                let operator = required_env("ONEIMG_UPYUN_OPERATOR")?;
                let password = required_env("ONEIMG_UPYUN_PASSWORD")?;
                let mut builder = services::Upyun::default()
                    .bucket(&bucket)
                    .operator(&operator)
                    .password(&password);
                if let Some(root) = optional_env("ONEIMG_UPYUN_ROOT") {
                    builder = builder.root(&root);
                }
                Operator::new(builder)
                    .map_err(|error| AppError::internal(error.to_string()))?
                    .finish()
            }
            "ftp" => {
                let endpoint = required_env("ONEIMG_FTP_ENDPOINT")?;
                let user = required_env("ONEIMG_FTP_USER")?;
                let password = required_env("ONEIMG_FTP_PASSWORD")?;
                let mut builder = services::Ftp::default()
                    .endpoint(&endpoint)
                    .user(&user)
                    .password(&password);
                if let Some(root) = optional_env("ONEIMG_FTP_ROOT") {
                    builder = builder.root(&root);
                }
                Operator::new(builder)
                    .map_err(|error| AppError::internal(error.to_string()))?
                    .finish()
            }
            "sftp" => {
                let endpoint = required_env("ONEIMG_SFTP_ENDPOINT")?;
                let user = required_env("ONEIMG_SFTP_USER")?;
                let key = required_env("ONEIMG_SFTP_KEY")?;
                let mut builder = services::Sftp::default()
                    .endpoint(&endpoint)
                    .user(&user)
                    .key(&key);
                if let Some(root) = optional_env("ONEIMG_SFTP_ROOT") {
                    builder = builder.root(&root);
                }
                Operator::new(builder)
                    .map_err(|error| AppError::internal(error.to_string()))?
                    .finish()
            }
            "webdav" => {
                let endpoint = required_env("ONEIMG_WEBDAV_ENDPOINT")?;
                let mut builder = services::Webdav::default().endpoint(&endpoint);
                if let Some(username) = optional_env("ONEIMG_WEBDAV_USERNAME") {
                    builder = builder.username(&username);
                }
                if let Some(password) = optional_env("ONEIMG_WEBDAV_PASSWORD") {
                    builder = builder.password(&password);
                }
                if let Some(token) = optional_env("ONEIMG_WEBDAV_TOKEN") {
                    builder = builder.token(&token);
                }
                if let Some(root) = optional_env("ONEIMG_WEBDAV_ROOT") {
                    builder = builder.root(&root);
                }
                Operator::new(builder)
                    .map_err(|error| AppError::internal(error.to_string()))?
                    .finish()
            }
            _ => {
                let builder = services::Fs::default().root(
                    config
                        .upload_dir
                        .to_str()
                        .ok_or_else(|| AppError::bad_request("upload path is not UTF-8"))?,
                );
                Operator::new(builder)
                    .map_err(|error| AppError::internal(error.to_string()))?
                    .finish()
            }
        };
        Ok(Self { operator })
    }

    pub async fn write(&self, path: &str, data: Vec<u8>) -> Result<(), AppError> {
        self.operator
            .write(path, data)
            .await
            .map(|_| ())
            .map_err(|error| AppError::internal(error.to_string()))
    }

    pub async fn write_file(&self, path: &str, file_path: &Path) -> Result<(), AppError> {
        let mut writer = self
            .operator
            .writer(path)
            .await
            .map_err(|error| AppError::internal(error.to_string()))?;
        let mut file = tokio::fs::File::open(file_path).await?;
        let mut buffer = vec![0_u8; 64 * 1024];
        loop {
            let read = file.read(&mut buffer).await?;
            if read == 0 {
                break;
            }
            writer
                .write(buffer[..read].to_vec())
                .await
                .map_err(|error| AppError::internal(error.to_string()))?;
        }
        writer
            .close()
            .await
            .map_err(|error| AppError::internal(error.to_string()))?;
        Ok(())
    }

    pub async fn read(&self, path: &str) -> Result<Vec<u8>, AppError> {
        let buffer = self
            .operator
            .read(path)
            .await
            .map_err(|error| AppError::internal(error.to_string()))?;
        Ok(buffer.to_bytes().to_vec())
    }

    pub async fn read_public(&self, path: &str) -> Result<Vec<u8>, AppError> {
        if !is_safe_storage_key(path) {
            return Err(AppError::not_found("file not found"));
        }
        let buffer = self
            .operator
            .read(path)
            .await
            .map_err(|_| AppError::not_found("file not found"))?;
        Ok(buffer.to_bytes().to_vec())
    }

    pub async fn delete(&self, path: &str) -> Result<(), AppError> {
        self.operator
            .delete(path)
            .await
            .map_err(|error| AppError::internal(error.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::is_safe_storage_key;

    #[test]
    fn public_keys_are_relative_and_cannot_traverse() {
        assert!(is_safe_storage_key("user/photo.png"));
        assert!(is_safe_storage_key("user/photo-thumb.png"));
        assert!(!is_safe_storage_key("../secret.png"));
        assert!(!is_safe_storage_key("/etc/passwd"));
        assert!(!is_safe_storage_key("user/../secret.png"));
        assert!(!is_safe_storage_key("user\\secret.png"));
        assert!(!is_safe_storage_key(""));
    }
}
