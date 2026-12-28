use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AppError {
    #[error("{0}")]
    BadRequest(String),
    #[error("unauthorized")]
    Unauthorized,
    #[error("forbidden")]
    Forbidden,
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Internal(String),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

impl AppError {
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::BadRequest(message.into())
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::NotFound(message.into())
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::Internal(message.into())
    }

    pub fn is_transient_database_error(&self) -> bool {
        match self {
            Self::Database(sqlx::Error::Database(error)) => {
                transient_database_code(error.code().as_deref())
                    || is_locked_message(error.message())
            }
            Self::Database(error) => is_locked_message(&error.to_string()),
            Self::Internal(message) => is_locked_message(message),
            _ => false,
        }
    }
}

fn transient_database_code(code: Option<&str>) -> bool {
    let Some(code) = code.and_then(|value| value.parse::<u32>().ok()) else {
        return false;
    };
    matches!(code, 1205 | 1213) || (code < 1000 && matches!(code & 0xff, 5 | 6))
}

fn is_locked_message(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    message.contains("database is locked")
        || message.contains("database table is locked")
        || message.contains("deadlock")
        || message.contains("lock wait timeout")
}

impl From<std::io::Error> for AppError {
    fn from(value: std::io::Error) -> Self {
        Self::Internal(value.to_string())
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let status = match &self {
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::Forbidden => StatusCode::FORBIDDEN,
            Self::NotFound(_) => StatusCode::NOT_FOUND,
            Self::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
            Self::Database(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        let message = self.to_string();
        (status, Json(json!({ "message": message }))).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::transient_database_code;

    #[test]
    fn recognizes_primary_extended_sqlite_and_mysql_lock_codes() {
        for code in ["5", "6", "517", "1205", "1213"] {
            assert!(transient_database_code(Some(code)), "{code}");
        }
        for code in [None, Some("1"), Some("1062"), Some("not-a-code")] {
            assert!(!transient_database_code(code), "{code:?}");
        }
    }
}
