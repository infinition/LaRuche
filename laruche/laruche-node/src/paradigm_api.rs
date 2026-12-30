//! Authenticated, same-origin access to the local procedural-memory service.

use crate::{auth_user, AppState};
use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Arc, time::Duration};

fn failure(status: StatusCode, code: &str) -> Response {
    (status, Json(json!({"error": code}))).into_response()
}

fn local_url(base: &str, resource: &str) -> Option<reqwest::Url> {
    let mut url = reqwest::Url::parse(base).ok()?;
    if url.scheme() != "http" || !matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
        || !url.username().is_empty() || url.password().is_some()
        || url.query().is_some() || url.fragment().is_some() || url.path() != "/"
    {
        return None;
    }
    url.set_path(&format!("/v1/{resource}"));
    Some(url)
}

async fn forward(resource: &str, query: &HashMap<String, String>, body: Option<Value>) -> Response {
    let Some(base) = laruche_essaim::paradigm_pont::ParadigmClient::service_url() else {
        return failure(StatusCode::SERVICE_UNAVAILABLE, "service_unavailable");
    };
    let Some(url) = local_url(&base, resource) else {
        return failure(StatusCode::BAD_REQUEST, "local_service_required");
    };
    let Ok(client) = reqwest::Client::builder().timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none()).build() else {
        return failure(StatusCode::BAD_GATEWAY, "service_unavailable");
    };
    let request = if let Some(body) = body { client.post(url).json(&body) } else { client.get(url).query(query) };
    let Ok(response) = request.send().await else {
        return failure(StatusCode::SERVICE_UNAVAILABLE, "service_unavailable");
    };
    let status = response.status();
    let Ok(payload) = response.json::<Value>().await else {
        return failure(StatusCode::BAD_GATEWAY, "service_incompatible");
    };
    if status == StatusCode::NOT_FOUND {
        return failure(StatusCode::BAD_GATEWAY, "service_incompatible");
    }
    (
        status,
        [(header::CACHE_CONTROL, "no-store"), (header::REFERRER_POLICY, "strict-origin-when-cross-origin"),
         (header::CONTENT_SECURITY_POLICY, "default-src 'none'; frame-ancestors 'none'")],
        Json(payload),
    ).into_response()
}

pub(crate) async fn read(
    State(state): State<Arc<AppState>>, headers: HeaderMap,
    Path(resource): Path<String>, Query(query): Query<HashMap<String, String>>,
) -> Response {
    if !auth_user::require_admin(&state, &headers).await {
        return failure(StatusCode::FORBIDDEN, "admin_required");
    }
    if !matches!(resource.as_str(), "config" | "telemetry" | "log" | "experiences" | "manifest") {
        return failure(StatusCode::NOT_FOUND, "unknown_resource");
    }
    forward(&resource, &query, None).await
}

pub(crate) async fn configure(
    State(state): State<Arc<AppState>>, headers: HeaderMap, Json(body): Json<Value>,
) -> Response {
    if !auth_user::require_admin(&state, &headers).await {
        return failure(StatusCode::FORBIDDEN, "admin_required");
    }
    forward("config", &HashMap::new(), Some(body)).await
}

pub(crate) async fn read_config(
    state: State<Arc<AppState>>, headers: HeaderMap,
) -> Response {
    read(state, headers, Path("config".to_string()), Query(HashMap::new())).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_only_targets_a_local_service() {
        for base in ["http://127.0.0.1:8765", "http://localhost:8765", "http://[::1]:8765"] {
            assert!(local_url(base, "config").is_some());
        }
        for base in ["https://example.com", "http://192.168.1.10:8765", "http://user@localhost:8765",
                     "http://localhost:8765/other", "http://localhost:8765?query=1"] {
            assert!(local_url(base, "config").is_none());
        }
    }
}
