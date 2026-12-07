//! Optional reranking: the best candidates of a search go to a reranker behind
//! `POST {baseUrl}/rerank` (the Cohere rerank API, also served by LiteLLM, Jina and others), which
//! orders them by how well they answer the query. Settings, client, cache and usage count.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use reqwest::header::RETRY_AFTER;
use rusqlite::{Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};

use crate::crypto::sha256_hex;
use crate::db::{get_setting, put_setting};
use crate::error::{ApiError, ApiResult};
use crate::index::embedder::error_message;
use crate::provider::{self, KeyChange, KeyInput, SavedKey};
use crate::state::{lock, now, AppState, SECS_PER_DAY};

const SETTINGS_KEY: &str = "rerank";
const API_KEY_KEY: &str = "rerank_api_key";
/// Reranked searches per day: `{"<unix day>": count}` for the last [`USAGE_DAYS`] days.
const USAGE_KEY: &str = "rerank_usage";
const USAGE_DAYS: i64 = 30;

pub const DEFAULT_CANDIDATES: u32 = 40;
pub const MIN_CANDIDATES: u32 = 5;
/// Cohere bills up to 100 documents as one search.
pub const MAX_CANDIDATES: u32 = 100;
/// A search waits this long for the reranker, then keeps its own order.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// Pause after a 429 without `Retry-After`.
const DEFAULT_PAUSE: Duration = Duration::from_secs(10);
/// Longest pause taken from `Retry-After`.
const MAX_PAUSE: Duration = Duration::from_secs(300);
/// Reranked orders kept in `AppState::rerank_cache`.
pub const RERANK_CACHE_ENTRIES: usize = 256;
const CONNECTION_TEST_QUERY: &str = "sourcelens connection test";
const CONNECTION_TEST_DOCUMENTS: [&str; 2] = ["fn connection_test() {}", "# SourceLens"];

/// Candidate chunk ids in the reranker's order, best first.
pub type RerankOrder = Arc<[i64]>;

/// The settings an owner edits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RerankConfig {
    pub enabled: bool,
    pub base_url: String,
    pub model: String,
    /// Best candidates of a search that the reranker orders.
    pub candidates: u32,
}

impl Default for RerankConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            base_url: String::new(),
            model: String::new(),
            candidates: DEFAULT_CANDIDATES,
        }
    }
}

impl RerankConfig {
    /// Trims the provider fields; the base URL loses its trailing `/`.
    fn normalized(mut self) -> Self {
        self.base_url = provider::normalize_base_url(&self.base_url);
        self.model = self.model.trim().to_string();
        self
    }
}

/// API view of the settings.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RerankSettings {
    #[serde(flatten)]
    pub config: RerankConfig,
    pub api_key_set: bool,
    /// Searches sent to the reranker today (UTC) and in the last 30 days; cached ones not counted.
    pub reranked_today: u64,
    pub reranked_last_30_days: u64,
}

/// Body of `PUT /api/settings/rerank` and `POST /api/settings/rerank/test`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RerankSettingsInput {
    #[serde(flatten)]
    pub config: RerankConfig,
    pub api_key: Option<String>,
    pub clear_api_key: Option<bool>,
}

struct Stored {
    config: RerankConfig,
    api_key: Option<String>,
}

async fn stored(state: &AppState) -> ApiResult<Stored> {
    let (json, sealed) = state
        .db
        .read(|conn| {
            Ok::<_, rusqlite::Error>((
                get_setting(conn, SETTINGS_KEY)?,
                get_setting(conn, API_KEY_KEY)?,
            ))
        })
        .await?;
    let config = match json {
        Some(bytes) => serde_json::from_slice(&bytes).map_err(ApiError::internal)?,
        None => RerankConfig::default(),
    };
    let api_key = match sealed {
        Some(sealed) => {
            let plain = state
                .key
                .open(&sealed)
                .ok_or_else(|| ApiError::internal("cannot decrypt the rerank API key"))?;
            Some(String::from_utf8(plain).map_err(ApiError::internal)?)
        }
        None => None,
    };
    Ok(Stored { config, api_key })
}

/// Current settings (defaults when never saved) with the usage count.
pub async fn settings(state: &AppState) -> ApiResult<RerankSettings> {
    let stored = stored(state).await?;
    let today = now().div_euclid(SECS_PER_DAY);
    let (reranked_today, reranked_last_30_days) =
        state.db.read(move |conn| usage(conn, today)).await?;
    Ok(RerankSettings {
        config: stored.config,
        api_key_set: stored.api_key.is_some(),
        reranked_today,
        reranked_last_30_days,
    })
}

// ── client ──────────────────────────────────────────────────────────────────

struct Reranker {
    http: reqwest::Client,
    url: String,
    model: String,
    api_key: Option<String>,
}

enum Failure {
    Timeout,
    RateLimited(Option<Duration>),
    Provider(String),
}

impl Failure {
    fn message(self) -> String {
        match self {
            Self::Timeout => format!(
                "The reranker did not answer within {} s.",
                REQUEST_TIMEOUT.as_secs()
            ),
            Self::RateLimited(_) => "The reranker is limiting requests (HTTP 429).".into(),
            Self::Provider(message) => message,
        }
    }
}

#[derive(Deserialize)]
struct RerankResponse {
    results: Vec<RerankItem>,
}

#[derive(Deserialize)]
struct RerankItem {
    index: usize,
    relevance_score: f64,
}

impl Reranker {
    fn new(state: &AppState, config: &RerankConfig, api_key: Option<String>) -> Self {
        Self {
            // Never follows redirects, like the embeddings client.
            http: state.sso_http.clone(),
            url: format!("{}/rerank", config.base_url.trim_end_matches('/')),
            model: config.model.clone(),
            api_key,
        }
    }

    /// Indices of `documents`, best first. Documents the reranker leaves out follow in their order.
    async fn rerank(&self, query: &str, documents: &[String]) -> Result<Vec<usize>, Failure> {
        let body = serde_json::json!({
            "model": self.model,
            "query": query,
            "documents": documents,
            "top_n": documents.len(),
        });
        let mut request = self
            .http
            .post(&self.url)
            .timeout(REQUEST_TIMEOUT)
            .json(&body);
        if let Some(key) = &self.api_key {
            request = request.bearer_auth(key);
        }
        let response = match request.send().await {
            Ok(response) => response,
            Err(err) if err.is_timeout() => return Err(Failure::Timeout),
            Err(err) => {
                return Err(Failure::Provider(format!(
                    "could not reach {}: {err}",
                    self.url
                )))
            }
        };
        let status = response.status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            let retry_after = response
                .headers()
                .get(RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
                .map(Duration::from_secs);
            return Err(Failure::RateLimited(retry_after));
        }
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(Failure::Provider(error_message(status, &body)));
        }
        let parsed: RerankResponse = response.json().await.map_err(|err| {
            if err.is_timeout() {
                Failure::Timeout
            } else {
                Failure::Provider(format!("unreadable response: {err}"))
            }
        })?;
        let mut scored: Vec<(usize, f64)> = Vec::with_capacity(parsed.results.len());
        let mut seen = vec![false; documents.len()];
        for item in parsed.results {
            match seen.get_mut(item.index) {
                Some(slot) if !*slot => *slot = true,
                _ => {
                    return Err(Failure::Provider(format!(
                        "invalid document index {} in response",
                        item.index
                    )))
                }
            }
            scored.push((item.index, item.relevance_score));
        }
        scored.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let mut order: Vec<usize> = scored.into_iter().map(|(index, _)| index).collect();
        order.extend((0..documents.len()).filter(|&index| !seen[index]));
        Ok(order)
    }
}

// ── search ──────────────────────────────────────────────────────────────────

/// What a search needs to rerank.
pub(crate) struct Active {
    reranker: Reranker,
    /// Candidates sent to the reranker.
    pub candidates: usize,
    /// Base URL and model: orders of another reranker are not reused.
    fingerprint: String,
}

/// `None` when reranking is off.
pub(crate) async fn load(state: &AppState) -> ApiResult<Option<Active>> {
    let stored = stored(state).await?;
    if !stored.config.enabled {
        return Ok(None);
    }
    let config = stored.config;
    Ok(Some(Active {
        reranker: Reranker::new(state, &config, stored.api_key),
        candidates: usize::try_from(config.candidates).unwrap_or(usize::MAX),
        fingerprint: sha256_hex(format!("{}\n{}", config.base_url, config.model).as_bytes()),
    }))
}

/// `ids` in the reranker's order, `documents[i]` being the text of `ids[i]`; or why reranking
/// failed: "timeout" | "rate_limited" | "provider_error". The same query over the same candidates
/// is answered from the cache.
pub(crate) async fn order(
    state: &AppState,
    active: &Active,
    query: &str,
    ids: &[i64],
    documents: &[String],
) -> Result<RerankOrder, &'static str> {
    let key = format!("{}\n{query}\n{ids:?}", active.fingerprint);
    if let Some(order) = lock(&state.rerank_cache).get(&key) {
        return Ok(order);
    }
    if state.rerank_gate.paused_for().is_some() {
        return Err("rate_limited");
    }
    let indices = match active.reranker.rerank(query, documents).await {
        Ok(indices) => indices,
        Err(Failure::Timeout) => return Err("timeout"),
        Err(Failure::RateLimited(retry_after)) => {
            let pause = retry_after.map_or(DEFAULT_PAUSE, |after| after.min(MAX_PAUSE));
            state.rerank_gate.pause(pause);
            return Err("rate_limited");
        }
        Err(Failure::Provider(message)) => {
            tracing::warn!("reranking failed: {message}");
            return Err("provider_error");
        }
    };
    let order: RerankOrder = indices.into_iter().map(|index| ids[index]).collect();
    lock(&state.rerank_cache).put(key, order.clone());
    let today = now().div_euclid(SECS_PER_DAY);
    let db = state.db.clone();
    // Counting must not hold up the search.
    tokio::spawn(async move {
        if let Err(err) = db.write(move |conn| record_usage(conn, today)).await {
            tracing::warn!("counting the reranked search failed: {err}");
        }
    });
    Ok(order)
}

// ── usage ───────────────────────────────────────────────────────────────────

fn usage_days(conn: &Connection) -> rusqlite::Result<BTreeMap<i64, u64>> {
    Ok(get_setting(conn, USAGE_KEY)?
        .and_then(|json| serde_json::from_slice(&json).ok())
        .unwrap_or_default())
}

/// Reranked searches `(today, last 30 days)`.
fn usage(conn: &Connection, today: i64) -> rusqlite::Result<(u64, u64)> {
    let days = usage_days(conn)?;
    let today_count = days.get(&today).copied().unwrap_or(0);
    let total = days
        .range(today - USAGE_DAYS + 1..=today)
        .map(|(_, n)| n)
        .sum();
    Ok((today_count, total))
}

fn record_usage(conn: &mut Connection, today: i64) -> rusqlite::Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut days = usage_days(&tx)?;
    *days.entry(today).or_insert(0) += 1;
    days.retain(|&day, _| day > today - USAGE_DAYS);
    let json = serde_json::to_string(&days)
        .map_err(|err| rusqlite::Error::ToSqlConversionFailure(Box::new(err)))?;
    put_setting(&tx, USAGE_KEY, json.as_str())?;
    tx.commit()
}

// ── settings ────────────────────────────────────────────────────────────────

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::unprocessable("invalid_rerank_settings", message)
}

/// Checks the fields that must be valid to talk to a reranker (`require_provider`) or to be stored.
fn validate(config: &RerankConfig, require_provider: bool) -> ApiResult<()> {
    let base_url = config.base_url.trim();
    if (require_provider || !base_url.is_empty()) && !provider::is_http_url(base_url) {
        return Err(invalid("Base URL must be an http or https URL."));
    }
    if require_provider && config.model.trim().is_empty() {
        return Err(invalid("Enter the model name."));
    }
    if !(MIN_CANDIDATES..=MAX_CANDIDATES).contains(&config.candidates) {
        return Err(invalid(format!(
            "Candidates must be between {MIN_CANDIDATES} and {MAX_CANDIDATES}."
        )));
    }
    Ok(())
}

/// The API key to use for `input`; see [`provider::resolve_api_key`].
fn resolve_api_key(input: &RerankSettingsInput, saved: &Stored) -> ApiResult<Option<String>> {
    provider::resolve_api_key(
        &KeyInput {
            api_key: input.api_key.as_deref(),
            clear: input.clear_api_key == Some(true),
            base_url: &input.config.base_url,
        },
        &SavedKey {
            api_key: saved.api_key.as_deref(),
            base_url: &saved.config.base_url,
        },
    )
}

async fn connection_test(reranker: &Reranker) -> Result<(), String> {
    let documents = CONNECTION_TEST_DOCUMENTS.map(str::to_string);
    let order = reranker
        .rerank(CONNECTION_TEST_QUERY, &documents)
        .await
        .map_err(Failure::message)?;
    if order.len() == documents.len() {
        Ok(())
    } else {
        Err("The reranker answered without an order of the documents.".into())
    }
}

/// `POST /api/settings/rerank/test`: tries the given settings without storing anything. Returns
/// the latency in milliseconds or a message for the user.
pub async fn test_connection(
    state: &AppState,
    input: &RerankSettingsInput,
) -> ApiResult<Result<u64, String>> {
    if let Err(err) = validate(&input.config, true) {
        return Ok(Err(err.message));
    }
    let saved = stored(state).await?;
    let api_key = resolve_api_key(input, &saved)?;
    let reranker = Reranker::new(state, &input.config.clone().normalized(), api_key);
    let started = Instant::now();
    let result = connection_test(&reranker).await;
    let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(result.map(|()| latency_ms))
}

/// Validates, tests (when enabled) and stores new settings.
pub async fn apply_settings(
    state: &AppState,
    input: RerankSettingsInput,
) -> ApiResult<RerankSettings> {
    validate(&input.config, input.config.enabled)?;
    let saved = stored(state).await?;
    let api_key = resolve_api_key(&input, &saved)?;
    let config = input.config.normalized();
    if config.enabled {
        let reranker = Reranker::new(state, &config, api_key.clone());
        connection_test(&reranker)
            .await
            .map_err(|message| ApiError::unprocessable("rerank_test_failed", message))?;
    }
    let change = KeyChange::new(api_key.as_deref(), saved.api_key.as_deref(), &state.key);
    let json = serde_json::to_string(&config).map_err(ApiError::internal)?;
    state
        .db
        .write(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            put_setting(&tx, SETTINGS_KEY, json.as_str())?;
            change.apply(&tx, API_KEY_KEY)?;
            tx.commit()
        })
        .await?;
    settings(state).await
}
