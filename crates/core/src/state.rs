use crate::config::Config;
use crate::rate_limit::RateLimiter;
use crate::storage::Storage;
use std::sync::Arc;

pub type DbPool = sqlx::AnyPool;

#[derive(Clone)]
pub struct AppState {
    pub pool: DbPool,
    pub redis: Option<redis::aio::MultiplexedConnection>,
    pub config: Arc<Config>,
    pub rate_limiter: Arc<RateLimiter>,
    pub storage: Storage,
}
