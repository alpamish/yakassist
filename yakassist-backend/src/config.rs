//! Application configuration loaded from environment variables.

use sqlx::PgPool;
use std::env;
use yakassist_core::{AppError, AppResult, Currency, ErrorCode, Language};

/// Application configuration.
#[derive(Debug, Clone)]
pub struct Config {
    pub env: String,
    pub port: u16,
    pub timezone: String,
    pub database_url: String,
    pub pg_database_url: String,
    pub telegram_bot_token: Option<String>,
    pub telegram_webhook_secret: Option<String>,
    pub telegram_webhook_url: Option<String>,
    pub jwt_secret: String,
    pub storage_backend: String,
    pub s3_endpoint: Option<String>,
    pub s3_bucket: Option<String>,
    pub ai_provider: String,
    pub ai_model: String,
    pub ai_endpoint: Option<String>,
    pub ai_api_key: Option<String>,
    /// Optional AI-assisted Inventory Skill. Off by default; only honored when
    /// the `ai_skills` cargo feature is also compiled in.
    pub ai_skills_enabled: bool,
    pub default_currency: Currency,
    pub default_language: Language,
    pub authorized_telegram_user_ids: Vec<i64>,
    pub local_storage_path: String,
}

impl Config {
    pub fn from_env() -> AppResult<Self> {
        // Load .env file if present (does not override existing env vars).
        let _ = dotenvy::dotenv();

        let env = env::var("APP_ENV").unwrap_or_else(|_| "development".to_string());
        let port: u16 = env::var("APP_PORT")
            .unwrap_or_else(|_| "8000".to_string())
            .parse()
            .unwrap_or(8000);
        let timezone = env::var("APP_TIMEZONE").unwrap_or_else(|_| "Asia/Kabul".to_string());
        let database_url = env::var("DATABASE_URL")
            .unwrap_or_else(|_| "postgres://yakhshi:yakhshi@localhost:5432/yakhshi".to_string());
        let pg_database_url = env::var("PG_DATABASE_URL").unwrap_or_else(|_| database_url.clone());
        let telegram_bot_token = env::var("TELEGRAM_BOT_TOKEN").ok();
        let telegram_webhook_secret = env::var("TELEGRAM_WEBHOOK_SECRET").ok();
        let telegram_webhook_url = env::var("TELEGRAM_WEBHOOK_URL").ok();
        let jwt_secret =
            env::var("JWT_SECRET").unwrap_or_else(|_| "dev-secret-change-me".to_string());
        let storage_backend = env::var("STORAGE_BACKEND").unwrap_or_else(|_| "local".to_string());
        let s3_endpoint = env::var("S3_ENDPOINT").ok();
        let s3_bucket = env::var("S3_BUCKET").ok();
        let ai_provider = env::var("AI_PROVIDER").unwrap_or_else(|_| "openai".to_string());
        let ai_model = env::var("AI_MODEL").unwrap_or_else(|_| "gpt-4o-mini".to_string());
        let ai_endpoint = env::var("AI_ENDPOINT").ok();
        let ai_api_key = env::var("AI_API_KEY").ok();
        let ai_skills_enabled = env::var("AI_SKILLS_ENABLED")
            .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
            .unwrap_or(false);
        let default_currency = Currency::AFN;
        let default_language = Language::Dari;
        let authorized_telegram_user_ids = env::var("AUTHORIZED_TELEGRAM_USER_IDS")
            .unwrap_or_default()
            .split(',')
            .filter(|s| !s.trim().is_empty())
            .filter_map(|s| s.trim().parse::<i64>().ok())
            .collect();
        let local_storage_path =
            env::var("LOCAL_STORAGE_PATH").unwrap_or_else(|_| "./data/uploads".to_string());

        Ok(Self {
            env,
            port,
            timezone,
            database_url,
            pg_database_url,
            telegram_bot_token,
            telegram_webhook_secret,
            telegram_webhook_url,
            jwt_secret,
            storage_backend,
            s3_endpoint,
            s3_bucket,
            ai_provider,
            ai_model,
            ai_endpoint,
            ai_api_key,
            ai_skills_enabled,
            default_currency,
            default_language,
            authorized_telegram_user_ids,
            local_storage_path,
        })
    }

    /// Create a SQLx connection pool to PostgreSQL.
    pub async fn database_pool(&self) -> AppResult<PgPool> {
        let pool = PgPool::connect(&self.database_url).await.map_err(|e| {
            AppError::new(
                ErrorCode::Internal,
                format!("Failed to connect to database: {e}"),
            )
        })?;
        Ok(pool)
    }
}
