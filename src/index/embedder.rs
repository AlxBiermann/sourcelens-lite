//! HTTP client for an OpenAI-compatible `POST {baseUrl}/embeddings` endpoint.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use reqwest::header::RETRY_AFTER;
use ring::rand::{SecureRandom, SystemRandom};
use serde::Deserialize;
use tokio::time::Instant;

use crate::state::lock;

const MAX_ATTEMPTS: u32 = 5;
const MAX_RETRY_DELAY: Duration = Duration::from_secs(60);
/// Back-off without `Retry-After` is `2^attempt` seconds, the exponent capped here.
const MAX_BACKOFF_EXPONENT: u32 = 6;
/// Random extra delay added to every retry, in milliseconds (inclusive upper bound).
const JITTER_MS: u64 = 250;
/// Self-hosted models on a CPU can take minutes for one large batch.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(300);
/// Longest provider error message passed on to the user.
const MAX_ERROR_MESSAGE_CHARS: usize = 300;

#[derive(Debug, thiserror::Error)]
pub enum EmbedError {
    /// The provider refused a single input (400/413).
    #[error("{0}")]
    Rejected(String),
    /// Network error, unexpected status or malformed response after all retries.
    #[error("{0}")]
    Provider(String),
}

pub struct Embedder {
    http: reqwest::Client,
    url: String,
    model: String,
    api_key: Option<String>,
    request_dimensions: Option<u32>,
    gate: Arc<RateGate>,
    /// How long one batch keeps retrying rate limits beyond `MAX_ATTEMPTS`.
    rate_limit_patience: Duration,
}

/// A pause after the provider answered 429, shared by every request that holds the gate: one rate
/// limit holds back all running jobs instead of each of them running into it on its own.
pub struct RateGate {
    /// Named in the log: "embedding", "rerank".
    provider: &'static str,
    until: Mutex<Option<Instant>>,
}

impl RateGate {
    pub fn new(provider: &'static str) -> Self {
        Self {
            provider,
            until: Mutex::new(None),
        }
    }

    /// Extends the pause to at least `delay` from now.
    pub(crate) fn pause(&self, delay: Duration) {
        let until = Instant::now() + delay;
        let mut current = lock(&self.until);
        if current.is_none_or(|current| current < until) {
            *current = Some(until);
            tracing::info!(
                "{} provider rate limit: pausing requests for {} s",
                self.provider,
                delay.as_secs()
            );
        }
    }

    /// Time left in the current pause; `None` when requests may go out.
    pub fn paused_for(&self) -> Option<Duration> {
        lock(&self.until)
            .map(|until| until.saturating_duration_since(Instant::now()))
            .filter(|left| !left.is_zero())
    }

    /// Waits until the pause ends, plus jitter so the waiting requests do not all start at once.
    async fn wait(&self) {
        let mut waited = false;
        loop {
            let until = *lock(&self.until);
            match until {
                Some(until) if until > Instant::now() => {
                    tokio::time::sleep_until(until).await;
                    waited = true;
                }
                _ => break,
            }
        }
        if waited {
            tokio::time::sleep(jitter()).await;
        }
    }
}

/// Outcome of one batch request after retries.
enum Failure {
    /// 400 or 413: the batch (or input) was refused; halving may help.
    Refused(String),
    Provider(String),
}

/// One slot per input: its vector, or the provider's reason for refusing that single input.
/// The outer `Err` is a provider failure that affects the whole call.
pub(crate) type PartialResult = Result<Vec<Result<Vec<f32>, String>>, String>;

#[derive(Deserialize)]
struct EmbeddingsResponse {
    data: Vec<EmbeddingItem>,
}

#[derive(Deserialize)]
struct EmbeddingItem {
    embedding: Vec<f32>,
    index: Option<usize>,
}

impl Embedder {
    pub fn new(
        http: reqwest::Client,
        base_url: &str,
        model: &str,
        api_key: Option<String>,
        request_dimensions: Option<u32>,
    ) -> Self {
        Self {
            http,
            url: format!("{}/embeddings", base_url.trim_end_matches('/')),
            model: model.to_string(),
            api_key,
            request_dimensions,
            gate: Arc::new(RateGate::new("embedding")),
            rate_limit_patience: Duration::ZERO,
        }
    }

    /// Shares `gate` with other embedders and keeps retrying rate limits of a batch for up to
    /// `patience` in total, instead of giving up after `MAX_ATTEMPTS`.
    pub fn with_rate_gate(mut self, gate: Arc<RateGate>, patience: Duration) -> Self {
        self.gate = gate;
        self.rate_limit_patience = patience;
        self
    }

    /// Embeds `inputs` in order and returns L2-normalised vectors.
    pub async fn embed(&self, inputs: &[String]) -> Result<Vec<Vec<f32>>, EmbedError> {
        let results = self
            .embed_partial(inputs)
            .await
            .map_err(EmbedError::Provider)?;
        results
            .into_iter()
            .map(|r| r.map_err(EmbedError::Rejected))
            .collect()
    }

    /// One request without retries, for a caller that waits on the answer (the search query):
    /// a failing provider must not hold up the search. Fails at once while the gate is paused.
    pub async fn embed_once(&self, inputs: &[String]) -> Result<Vec<Vec<f32>>, EmbedError> {
        if self.gate.paused_for().is_some() {
            return Err(EmbedError::Provider(
                "the embedding provider is limiting requests".into(),
            ));
        }
        self.request(inputs, 1, Duration::ZERO)
            .await
            .map_err(|failure| match failure {
                Failure::Refused(message) => EmbedError::Rejected(message),
                Failure::Provider(message) => EmbedError::Provider(message),
            })
    }

    /// Like `embed`, but a refused single input yields `Err(message)` in its slot instead of failing
    /// the whole call. Refused batches are split in halves and retried.
    pub(crate) fn embed_partial<'a>(
        &'a self,
        inputs: &'a [String],
    ) -> Pin<Box<dyn Future<Output = PartialResult> + Send + 'a>> {
        Box::pin(async move {
            if inputs.is_empty() {
                return Ok(Vec::new());
            }
            match self
                .request(inputs, MAX_ATTEMPTS, self.rate_limit_patience)
                .await
            {
                Ok(vectors) => Ok(vectors.into_iter().map(Ok).collect()),
                Err(Failure::Refused(_)) if inputs.len() > 1 => {
                    let (left, right) = inputs.split_at(inputs.len() / 2);
                    let mut out = self.embed_partial(left).await?;
                    out.extend(self.embed_partial(right).await?);
                    Ok(out)
                }
                Err(Failure::Refused(message)) => Ok(vec![Err(message)]),
                Err(Failure::Provider(message)) => Err(message),
            }
        })
    }

    /// One batch with up to `max_attempts` attempts; network errors, 429 and 5xx are retried. A 429
    /// pauses the gate for every request and is retried past `max_attempts` while the total wait
    /// stays within `patience`.
    async fn request(
        &self,
        inputs: &[String],
        max_attempts: u32,
        patience: Duration,
    ) -> Result<Vec<Vec<f32>>, Failure> {
        let mut body = serde_json::json!({ "model": self.model, "input": inputs });
        if let Some(dimensions) = self.request_dimensions {
            body["dimensions"] = dimensions.into();
        }
        let started = Instant::now();
        let mut attempt = 0;
        loop {
            self.gate.wait().await;
            let mut builder = self
                .http
                .post(&self.url)
                .timeout(REQUEST_TIMEOUT)
                .json(&body);
            if let Some(key) = &self.api_key {
                builder = builder.bearer_auth(key);
            }
            let (retry_after, rate_limited, error) = match builder.send().await {
                Err(err) => (None, false, format!("could not reach {}: {err}", self.url)),
                Ok(response) => {
                    let status = response.status();
                    if status.is_success() {
                        return parse_response(response, inputs.len()).await;
                    }
                    let retry_after = response
                        .headers()
                        .get(RETRY_AFTER)
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| v.trim().parse::<u64>().ok())
                        .map(Duration::from_secs);
                    let message = error_message(status, &response.text().await.unwrap_or_default());
                    if status == StatusCode::BAD_REQUEST || status == StatusCode::PAYLOAD_TOO_LARGE
                    {
                        return Err(Failure::Refused(message));
                    }
                    if status != StatusCode::TOO_MANY_REQUESTS && !status.is_server_error() {
                        return Err(Failure::Provider(message));
                    }
                    (
                        retry_after,
                        status == StatusCode::TOO_MANY_REQUESTS,
                        message,
                    )
                }
            };
            let delay = retry_delay(attempt, retry_after);
            attempt += 1;
            if rate_limited {
                // Also when giving up: the limit holds for every other request too.
                self.gate.pause(delay);
                if attempt >= max_attempts && started.elapsed() + delay > patience {
                    return Err(Failure::Provider(error));
                }
            } else {
                if attempt >= max_attempts {
                    return Err(Failure::Provider(error));
                }
                tokio::time::sleep(delay).await;
            }
        }
    }
}

async fn parse_response(
    response: reqwest::Response,
    expected: usize,
) -> Result<Vec<Vec<f32>>, Failure> {
    let parsed: EmbeddingsResponse = response
        .json()
        .await
        .map_err(|err| Failure::Provider(format!("unreadable response: {err}")))?;
    if parsed.data.len() != expected {
        return Err(Failure::Provider(format!(
            "expected {expected} embeddings, received {}",
            parsed.data.len()
        )));
    }
    let mut slots: Vec<Option<Vec<f32>>> = vec![None; expected];
    for (position, item) in parsed.data.into_iter().enumerate() {
        let index = item.index.unwrap_or(position);
        match slots.get_mut(index) {
            Some(slot @ None) => *slot = Some(normalize(item.embedding)),
            _ => {
                return Err(Failure::Provider(format!(
                    "invalid embedding index {index} in response"
                )))
            }
        }
    }
    slots
        .into_iter()
        .map(|slot| {
            slot.filter(|v| !v.is_empty())
                .ok_or_else(|| Failure::Provider("response contains an empty embedding".into()))
        })
        .collect()
}

fn normalize(mut vector: Vec<f32>) -> Vec<f32> {
    let norm = vector.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 && norm.is_finite() {
        for x in &mut vector {
            *x /= norm;
        }
    }
    vector
}

fn retry_delay(attempt: u32, retry_after: Option<Duration>) -> Duration {
    let base = retry_after
        .unwrap_or_else(|| Duration::from_secs(1u64 << attempt.min(MAX_BACKOFF_EXPONENT)));
    base.min(MAX_RETRY_DELAY) + jitter()
}

/// Random delay of 0 to `JITTER_MS` milliseconds.
fn jitter() -> Duration {
    let mut bytes = [0u8; 2];
    let ms = match SystemRandom::new().fill(&mut bytes) {
        Ok(()) => u64::from(u16::from_le_bytes(bytes)) % (JITTER_MS + 1),
        Err(_) => 0,
    };
    Duration::from_millis(ms)
}

/// The status plus the JSON `error.message` field. Nothing else of the body is passed on: the base
/// URL can point anywhere, and the body must not turn the connection test into a way to read it.
pub(crate) fn error_message(status: StatusCode, body: &str) -> String {
    let message = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| {
            v.pointer("/error/message")?.as_str().map(|m| {
                m.trim()
                    .chars()
                    .take(MAX_ERROR_MESSAGE_CHARS)
                    .collect::<String>()
            })
        })
        .filter(|m| !m.is_empty());
    match message {
        Some(message) => format!("HTTP {}: {message}", status.as_u16()),
        None => format!("HTTP {}", status.as_u16()),
    }
}
