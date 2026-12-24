use crate::config::Config;
use crate::storage::Storage;
use std::sync::Arc;

pub type DbPool = sqlx::AnyPool;

#[derive(Clone)]
pub struct AppState {
    pub pool: DbPool,
    pub config: Arc<Config>,
    pub storage: Storage,
}
