#![cfg(test)]
use sqlx::PgPool;
use std::sync::atomic::{AtomicI64, Ordering};
use yakassist_ai::CloudProvider;
use yakassist_core::Language;
use yakassist_messaging::MessageProcessor;
static NEXT_ID: AtomicI64 = AtomicI64::new(9_970_000_000);
#[tokio::test]
async fn probe_admin() {
    let Some(url) = std::env::var("TEST_DATABASE_URL").ok() else {
        eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
        return;
    };
    let pool = PgPool::connect(&url).await.unwrap();
    crate::dedup::ensure_schema(&pool).await.unwrap();
    let admin = NEXT_ID.fetch_add(1, Ordering::SeqCst);
    let target = NEXT_ID.fetch_add(1, Ordering::SeqCst);
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1,'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(admin.to_string()).execute(&pool).await.unwrap();
    let proc = crate::message_processor::BackendMessageProcessor::new(pool.clone(), CloudProvider::default());
    for (i, cmd) in [
        "assign role to 12345 as operator",
        "record exchange rate 1 afn = 0.012 usd",
        "create account petty cash cash afn",
    ].iter().enumerate() {
        let r = proc.handle_inbound_text(admin, admin, Some(i as i32 + 1), cmd, Some(Language::English)).await;
        match r {
            Ok(m) => eprintln!("PROBE_ADMIN[{}] should_send={} text={:?}", cmd, m.should_send, m.text),
            Err(e) => eprintln!("PROBE_ADMIN[{}] ERR {:?}", cmd, e),
        }
    }
    let role: (String,) = sqlx::query_as("SELECT role FROM user_roles WHERE user_id = '12345'").fetch_one(&pool).await.unwrap();
    eprintln!("PROBE_ADMIN target role={}", role.0);
    let acct: (i64,) = sqlx::query_as("SELECT count(*) FROM financial_accounts WHERE name = 'petty cash'").fetch_one(&pool).await.unwrap();
    eprintln!("PROBE_ADMIN accounts={}", acct.0);
    let er: (i64,) = sqlx::query_as("SELECT count(*) FROM exchange_rates").fetch_one(&pool).await.unwrap();
    eprintln!("PROBE_ADMIN rates={}", er.0);
}
