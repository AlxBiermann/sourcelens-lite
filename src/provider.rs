//! Settings shared by the external model providers (embeddings, reranking): base URL and API key.

use reqwest::Url;
use rusqlite::Connection;

use crate::crypto::SecretKey;
use crate::db::{delete_setting, put_setting};
use crate::error::{ApiError, ApiResult};

/// The base URL without surrounding blanks and trailing `/`.
pub fn normalize_base_url(base_url: &str) -> String {
    base_url.trim().trim_end_matches('/').to_string()
}

/// Whether `base_url` is an http or https URL with a host.
pub fn is_http_url(base_url: &str) -> bool {
    Url::parse(base_url.trim())
        .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.host().is_some())
}

/// What the owner asked for in a settings form: a new key, removing the saved one, or neither.
pub struct KeyInput<'a> {
    pub api_key: Option<&'a str>,
    pub clear: bool,
    pub base_url: &'a str,
}

/// The saved key and the base URL it was saved with.
pub struct SavedKey<'a> {
    pub api_key: Option<&'a str>,
    pub base_url: &'a str,
}

/// The API key to use: an explicit new key, none when clearing, the saved key only for the base
/// URL it was saved with.
pub fn resolve_api_key(input: &KeyInput, saved: &SavedKey) -> ApiResult<Option<String>> {
    if input.clear {
        return Ok(None);
    }
    if let Some(key) = input.api_key.map(str::trim) {
        if !key.is_empty() {
            return Ok(Some(key.to_string()));
        }
    }
    match saved.api_key {
        Some(key) if normalize_base_url(input.base_url) == saved.base_url => {
            Ok(Some(key.to_string()))
        }
        Some(_) => Err(ApiError::unprocessable(
            "api_key_required",
            "Enter the API key for the new base URL.",
        )),
        None => Ok(None),
    }
}

/// How the stored (sealed) key changes.
pub enum KeyChange {
    Keep,
    Set(Vec<u8>),
    Clear,
}

impl KeyChange {
    /// The change from the saved key to `api_key`.
    pub fn new(api_key: Option<&str>, saved: Option<&str>, key: &SecretKey) -> Self {
        match api_key {
            None if saved.is_some() => Self::Clear,
            Some(new) if saved != Some(new) => Self::Set(key.seal(new.as_bytes())),
            _ => Self::Keep,
        }
    }

    /// Writes the change to `settings[setting]`.
    pub fn apply(self, conn: &Connection, setting: &str) -> rusqlite::Result<()> {
        match self {
            Self::Keep => Ok(()),
            Self::Set(sealed) => put_setting(conn, setting, &sealed),
            Self::Clear => delete_setting(conn, setting),
        }
    }
}
