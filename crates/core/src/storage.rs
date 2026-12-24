use crate::config::Config;
use crate::error::AppError;
use opendal::{services, Operator};

#[derive(Clone)]
pub struct Storage {
    operator: Operator,
}

impl Storage {
    pub fn from_config(config: &Config) -> Result<Self, AppError> {
        let driver = std::env::var("ONEIMG_STORAGE_DRIVER").unwrap_or_else(|_| "local".to_string());
        let operator = match driver.as_str() {
            "s3" => {
                let bucket = std::env::var("ONEIMG_S3_BUCKET")
                    .map_err(|_| AppError::bad_request("ONEIMG_S3_BUCKET is required"))?;
                let region =
                    std::env::var("ONEIMG_S3_REGION").unwrap_or_else(|_| "us-east-1".to_string());
                let endpoint = std::env::var("ONEIMG_S3_ENDPOINT")
                    .map_err(|_| AppError::bad_request("ONEIMG_S3_ENDPOINT is required"))?;
                let access_key_id = std::env::var("ONEIMG_S3_ACCESS_KEY_ID")
                    .map_err(|_| AppError::bad_request("ONEIMG_S3_ACCESS_KEY_ID is required"))?;
                let secret_access_key =
                    std::env::var("ONEIMG_S3_SECRET_ACCESS_KEY").map_err(|_| {
                        AppError::bad_request("ONEIMG_S3_SECRET_ACCESS_KEY is required")
                    })?;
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

    pub async fn read(&self, path: &str) -> Result<Vec<u8>, AppError> {
        let buffer = self
            .operator
            .read(path)
            .await
            .map_err(|error| AppError::internal(error.to_string()))?;
        Ok(buffer.to_bytes().to_vec())
    }

    pub async fn delete(&self, path: &str) -> Result<(), AppError> {
        self.operator
            .delete(path)
            .await
            .map_err(|error| AppError::internal(error.to_string()))
    }
}
