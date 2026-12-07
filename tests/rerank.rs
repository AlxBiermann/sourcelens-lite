mod common;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use common::{
    api, functions_source, index_files, insert_repo_async, member_session, new_state,
    owner_session, serve,
};
use serde_json::{json, Value};
use sourcelens::search::rerank::{self, RerankConfig, RerankSettingsInput};
use sourcelens::search::{self, Filter, SearchRequest, SearchResponse};
use sourcelens::state::AppState;
use tempfile::TempDir;

// ── fake reranker ───────────────────────────────────────────────────────────

#[derive(Default)]
struct FakeState {
    requests: Mutex<Vec<Value>>,
    /// Failures answered before the normal behaviour: `(status, Retry-After)`.
    script: Mutex<VecDeque<(u16, Option<&'static str>)>>,
}

/// Scores every document by its index, so the reranker reverses the candidates.
async fn fake_rerank(State(state): State<Arc<FakeState>>, Json(body): Json<Value>) -> Response {
    let documents = body["documents"].as_array().map_or(0, Vec::len);
    state.requests.lock().unwrap().push(body);
    if let Some((status, retry_after)) = state.script.lock().unwrap().pop_front() {
        let mut response = (
            StatusCode::from_u16(status).unwrap(),
            Json(json!({ "error": { "message": format!("scripted failure {status}") } })),
        )
            .into_response();
        if let Some(value) = retry_after {
            response
                .headers_mut()
                .insert("retry-after", value.parse().unwrap());
        }
        return response;
    }
    let results: Vec<Value> = (0..documents)
        .rev()
        .map(|index| json!({ "index": index, "relevance_score": index as f64 }))
        .collect();
    Json(json!({ "results": results })).into_response()
}

struct Fake {
    state: Arc<FakeState>,
    base_url: String,
}

impl Fake {
    async fn start() -> Self {
        let state = Arc::new(FakeState::default());
        let app = Router::new()
            .route("/v1/rerank", post(fake_rerank))
            .with_state(state.clone());
        let base_url = format!("{}/v1", serve(app).await);
        Self { state, base_url }
    }

    fn requests(&self) -> Vec<Value> {
        self.state.requests.lock().unwrap().clone()
    }

    fn script(&self, failures: &[(u16, Option<&'static str>)]) {
        self.state
            .script
            .lock()
            .unwrap()
            .extend(failures.iter().copied());
    }
}

// ── helpers ─────────────────────────────────────────────────────────────────

fn input(fake: &Fake, enabled: bool, candidates: u32) -> RerankSettingsInput {
    RerankSettingsInput {
        config: RerankConfig {
            enabled,
            base_url: fake.base_url.clone(),
            model: "rerank-fast".into(),
            candidates,
        },
        api_key: None,
        clear_api_key: None,
    }
}

/// A repository whose four files each hold two chunks that match "compute value input".
async fn setup(fake: &Fake, candidates: u32) -> (TempDir, AppState, i64) {
    let tmp = TempDir::new().unwrap();
    let state = new_state(&tmp, |_| {});
    let repo = insert_repo_async(&state, 1, "acme/api", "connected").await;
    let files: Vec<(String, String)> = ["alpha", "beta", "gamma", "delta"]
        .iter()
        .map(|name| (format!("src/{name}.rs"), functions_source(name, 2)))
        .collect();
    index_files(&state, repo, &files).await;
    rerank::apply_settings(&state, input(fake, true, candidates))
        .await
        .unwrap();
    (tmp, state, repo)
}

async fn run(
    state: &AppState,
    repo: i64,
    query: &str,
    offset: usize,
    rerank: bool,
) -> SearchResponse {
    search::search(
        state,
        SearchRequest {
            query: query.to_string(),
            filter: Filter::new(vec![repo], &[] as &[String], None).unwrap(),
            limit: Some(4),
            offset,
            rerank,
        },
    )
    .await
    .unwrap()
}

fn places(response: &SearchResponse) -> Vec<(String, u32)> {
    response
        .hits
        .iter()
        .map(|hit| (hit.path.clone(), hit.start_line))
        .collect()
}

/// Every hit of `query` without reranking, in pages of 4.
async fn all_places(state: &AppState, repo: i64, query: &str) -> Vec<(String, u32)> {
    let mut out = Vec::new();
    let mut offset = 0;
    loop {
        let page = run(state, repo, query, offset, false).await;
        out.extend(places(&page));
        if !page.has_more {
            return out;
        }
        offset += 4;
    }
}

// ── search ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn phrases_are_ordered_by_the_reranker() {
    let fake = Fake::start().await;
    let (_tmp, state, repo) = setup(&fake, 5).await;
    let query = "compute value input";
    let baseline = all_places(&state, repo, query).await;
    assert!(baseline.len() > 5, "{baseline:?}");

    let first = run(&state, repo, query, 0, true).await;
    let second = run(&state, repo, query, 4, true).await;
    assert!(first.reranked && second.reranked);
    assert_eq!(first.rerank_unavailable, None);
    let mut reranked = places(&first);
    reranked.extend(places(&second));
    // The fake reverses the five candidates; the rest keep their order.
    let mut expected: Vec<_> = baseline[..5].iter().rev().cloned().collect();
    expected.extend(baseline[5..8].iter().cloned());
    assert_eq!(reranked, expected);

    // The settings test plus one search: the second page came from the cache.
    let requests = fake.requests();
    assert_eq!(requests.len(), 2);
    let sent = &requests[1];
    assert_eq!(sent["model"], "rerank-fast");
    assert_eq!(sent["query"], query);
    assert_eq!(sent["top_n"], 5);
    let documents = sent["documents"].as_array().unwrap();
    assert_eq!(documents.len(), 5);
    assert!(documents[0]
        .as_str()
        .unwrap()
        .starts_with(&format!("{}\n", baseline[0].0)));
}

#[tokio::test]
async fn single_names_and_opted_out_searches_keep_their_order() {
    let fake = Fake::start().await;
    let (_tmp, state, repo) = setup(&fake, 5).await;
    let before = fake.requests().len();
    for (query, rerank) in [
        ("alpha_0", true),
        ("compute", true),
        ("compute value input", false),
    ] {
        let response = run(&state, repo, query, 0, rerank).await;
        assert!(!response.reranked, "{query}");
        assert_eq!(response.rerank_unavailable, None, "{query}");
    }
    assert_eq!(fake.requests().len(), before);
}

#[tokio::test]
async fn a_failing_reranker_leaves_the_order_and_says_why() {
    let fake = Fake::start().await;
    let (_tmp, state, repo) = setup(&fake, 5).await;
    let query = "compute value input";
    let baseline = places(&run(&state, repo, query, 0, false).await);
    fake.script(&[(500, None)]);
    let response = run(&state, repo, query, 0, true).await;
    assert!(!response.reranked);
    assert_eq!(response.rerank_unavailable, Some("provider_error"));
    assert_eq!(places(&response), baseline);
}

#[tokio::test]
async fn a_rate_limit_pauses_reranking() {
    let fake = Fake::start().await;
    let (_tmp, state, repo) = setup(&fake, 5).await;
    fake.script(&[(429, Some("30"))]);
    let response = run(&state, repo, "compute value input", 0, true).await;
    assert_eq!(response.rerank_unavailable, Some("rate_limited"));
    let before = fake.requests().len();
    let response = run(&state, repo, "input value compute please", 0, true).await;
    assert_eq!(response.rerank_unavailable, Some("rate_limited"));
    assert_eq!(fake.requests().len(), before);
}

// ── HTTP: /api/settings/rerank ──────────────────────────────────────────────

#[tokio::test]
async fn settings_are_tested_before_saving_and_count_reranked_searches() {
    let fake = Fake::start().await;
    let tmp = TempDir::new().unwrap();
    let state = new_state(&tmp, |_| {});
    let app = sourcelens::http::router(state.clone());
    let owner = owner_session(&state, "alex").await;
    let member = member_session(&state, "mia").await;
    let body = json!({
        "enabled": true,
        "baseUrl": fake.base_url,
        "model": "rerank-fast",
        "candidates": 20,
    });

    let (status, got, _) = api(&app, "GET", "/api/settings/rerank", &member, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(got["enabled"], false);
    assert_eq!(got["candidates"], 40);
    let (status, _, _) = api(
        &app,
        "PUT",
        "/api/settings/rerank",
        &member,
        Some(body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    fake.script(&[(401, None)]);
    let (status, got, _) = api(
        &app,
        "PUT",
        "/api/settings/rerank",
        &owner,
        Some(body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(got["error"]["code"], "rerank_test_failed");
    let (_, got, _) = api(&app, "GET", "/api/settings/rerank", &owner, None).await;
    assert_eq!(got["enabled"], false);

    let (status, got, _) = api(
        &app,
        "POST",
        "/api/settings/rerank/test",
        &owner,
        Some(body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(got["ok"], true);
    let (status, got, _) = api(&app, "PUT", "/api/settings/rerank", &owner, Some(body)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(got["enabled"], true);
    assert_eq!(got["candidates"], 20);
    assert_eq!(got["rerankedToday"], 0);

    let repo = insert_repo_async(&state, 1, "acme/api", "connected").await;
    index_files(
        &state,
        repo,
        &[("src/alpha.rs", functions_source("alpha", 3))],
    )
    .await;
    assert!(
        run(&state, repo, "compute value input", 0, true)
            .await
            .reranked
    );
    let mut counted = 0;
    for _ in 0..50 {
        let (_, got, _) = api(&app, "GET", "/api/settings/rerank", &owner, None).await;
        counted = got["rerankedToday"].as_u64().unwrap();
        if counted == 1 {
            assert_eq!(got["rerankedLast30Days"], 1);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(counted, 1);
}
