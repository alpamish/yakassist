//! Shared application state passed to Axum handlers.

use sqlx::PgPool;
use yakassist_core::{Currency, Language};

use crate::config::Config;
use crate::message_processor::BackendMessageProcessor;

/// Global application state.
#[derive(Clone)]
pub struct AppState {
    pub config: Config,
    pub db: PgPool,
    pub processor: BackendMessageProcessor,
    pub ai_provider: yakassist_ai::CloudProvider,
}

impl AppState {
    pub fn new(config: Config, db: PgPool) -> Self {
        let ai_provider = yakassist_ai::CloudProvider::new(
            config.ai_endpoint.clone().unwrap_or_default(),
            config.ai_model.clone(),
            config.ai_api_key.clone().unwrap_or_default(),
        );
        let processor = BackendMessageProcessor::new(db.clone(), ai_provider.clone())
            .with_ai_skills_enabled(config.ai_skills_enabled);
        Self {
            config,
            db,
            processor,
            ai_provider,
        }
    }
}
