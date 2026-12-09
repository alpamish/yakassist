use std::net::SocketAddr;
use tokio::net::TcpListener;
use tracing::{info, warn};
use yakassist_core::AppError;

mod command;
mod command_engine;
mod config;
mod dates;
mod dedup;
mod error;
mod formatting;
mod intent;
mod interpreter;
mod language;
mod message_processor;
mod parsers;
mod permissions;
mod router;
mod telegram_redact;
#[cfg(test)]
mod phase_a_nli_persistence_tests;
#[cfg(test)]
mod phase_b_skill_router_tests;
#[cfg(test)]
mod phase5_regression_tests;
#[cfg(test)]
mod phase4_t10_tests;
#[cfg(test)]
mod phase4_t12_1_tests;
#[cfg(test)]
mod phase4_t12_tests;
#[cfg(test)]
mod phase4_t13_tests;
#[cfg(test)]
mod phase4_t14_tests;
#[cfg(test)]
mod phase4_t23_tests;
#[cfg(test)]
mod phase4_t24_tests;
#[cfg(test)]
mod phase4_t25_tests;
#[cfg(test)]
mod phase4_t26_tests;
#[cfg(test)]
mod phase4_t27_tests;
#[cfg(test)]
mod phase4_t29_tests;
#[cfg(test)]
mod phase4_t30_tests;
mod preferences;
mod routes;
mod session;
mod state;
// Optional AI-assisted skills (feature ai_skills, off by default).
#[cfg(feature = "ai_skills")]
mod skills;

use config::Config;
use error::ApiError;
use routes::router;
use state::AppState;

#[tokio::main]
async fn main() -> Result<(), ApiError> {
    // Initialize tracing (structured logs)
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    info!("Starting Yakshi Assistant backend");

    let config = Config::from_env().map_err(ApiError)?;
    info!(
        "Configuration loaded (env: {}, timezone: {})",
        config.env, config.timezone
    );

    let db_pool = config.database_pool().await.map_err(ApiError)?;
    info!("Database connection pool established");

    // Apply migrations if the deployment has a migrations directory; then make
    // sure the runtime idempotency/preferences tables exist even when the
    // database was set up manually. Both steps are idempotent.
    match sqlx::migrate!("../migrations").run(&db_pool).await {
        Ok(()) => info!("Database migrations applied"),
        Err(err) => warn!("Migration runner skipped/failed: {err}"),
    }
    dedup::ensure_schema(&db_pool).await.map_err(ApiError)?;
    info!("Runtime schema ensured (processed_messages, user_preferences)");

    // Explicitly seed configured administrators (no implicit admin for unknown users).
    permissions::seed_admins(&db_pool, &config.authorized_telegram_user_ids).await;
    info!(
        "Seeded {} configured administrator(s)",
        config.authorized_telegram_user_ids.len()
    );

    let app_state = AppState::new(config.clone(), db_pool);
    info!(
        "Message processor initialized for {} authorized user(s)",
        app_state.config.authorized_telegram_user_ids.len()
    );

    // Build the Axum application
    let app = router(app_state);

    let addr: SocketAddr = format!("0.0.0.0:{}", config.port).parse()?;
    info!("Listening on http://{}", addr);

    let listener = TcpListener::bind(addr).await.map_err(|e| {
        ApiError(AppError::new(
            yakassist_core::ErrorCode::Internal,
            format!("Failed to bind: {e}"),
        ))
    })?;
    axum::serve(listener, app).await.map_err(|e| {
        ApiError(AppError::new(
            yakassist_core::ErrorCode::Internal,
            format!("Server error: {e}"),
        ))
    })?;

    Ok(())
}
