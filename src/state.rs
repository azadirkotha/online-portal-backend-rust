use sqlx::MySqlPool;

use crate::ad_counter::AdCounter;
use crate::cache::{PublicCache, ViewCounter};
use crate::config::AppConfig;

#[derive(Clone)]
pub struct AppState {
    pub db_pool: MySqlPool,
    pub config: AppConfig,
    pub cache: PublicCache,
    /// article views waiting to be written to the database
    pub views: ViewCounter,
    /// ad impressions / clicks waiting to be written to the database
    pub ads: AdCounter,
}