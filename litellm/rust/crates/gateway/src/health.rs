use std::time::Duration;

use axum::{
    Json, Router,
    extract::State,
    http::{Method, request::Parts},
    routing::get,
};
use litellm_db::Pools;
use serde_json::{Value, json};

use crate::AppState;

const DATABASE_CHECK_TIMEOUT: Duration = Duration::from_secs(2);

pub(crate) fn is_probe(request: &Parts) -> bool {
    request.method == Method::GET
        && matches!(
            request.uri.path(),
            "/health/liveliness" | "/health/readiness"
        )
        && request.uri.query().is_none()
}

pub(crate) fn router(state: AppState) -> Router {
    Router::new()
        .route(
            "/health/liveliness",
            get(|| async { Json(json!({"status": "healthy"})) }),
        )
        .route("/health/readiness", get(health_readiness))
        .with_state(state)
}

async fn health_readiness(State(database): State<Option<Pools>>) -> Json<Value> {
    let db = match &database {
        None => "Not connected",
        Some(pools) => {
            let check = litellm_db::health_check(pools);
            match litellm_db::within(Some(DATABASE_CHECK_TIMEOUT), check).await {
                Ok(_) => "connected",
                Err(_) => "disconnected",
            }
        }
    };
    Json(json!({"status": "healthy", "db": db}))
}
