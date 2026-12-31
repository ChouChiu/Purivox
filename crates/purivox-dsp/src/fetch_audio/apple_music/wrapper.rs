//! HTTP client for a local [wrapper-lite](https://github.com/WorldObservationLog/wrapper)
//! Apple Music decryption service.
//!
//! wrapper-lite exposes `/status`, `/m3u8`, `/key`, `/lyrics`, `/webplayback`
//! and `/license` on one local port. Purivox uses `/m3u8` to resolve the
//! FairPlay HLS stream and `/key` to obtain the per-track decryption template.

use std::time::Duration;

use serde_json::Value;
use temari::rounds::Template;

use crate::error::{PurivoxError, Result};
use crate::shared::progress::CancellationToken;

/// Prefetch key URI in Apple Music media playlists; its template is requested
/// with `adamId=0`.
pub const PREFETCH_KEY_URI: &str = "skd://itunes.apple.com/P000000000/s1/e1";

/// Client bound to one wrapper-lite base URL.
#[derive(Debug, Clone)]
pub struct WrapperLiteClient {
    base_url: String,
    agent: ureq::Agent,
}

impl WrapperLiteClient {
    /// Creates a client for `base_url` (for example `http://127.0.0.1:12340`).
    pub fn new(base_url: &str) -> Result<Self> {
        let trimmed = base_url.trim().trim_end_matches('/');
        if trimmed.is_empty() {
            return Err(PurivoxError::InvalidArgument(
                "wrapper-lite URL is empty".into(),
            ));
        }
        let valid = (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
            && trimmed
                .split_once("://")
                .map(|(_, rest)| !rest.is_empty() && !rest.starts_with('/'))
                .unwrap_or(false)
            && !trimmed.chars().any(char::is_whitespace);
        if !valid {
            return Err(PurivoxError::InvalidArgument(format!(
                "invalid wrapper-lite URL: {trimmed}"
            )));
        }
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .http_status_as_error(false)
            .build();
        Ok(Self {
            base_url: trimmed.to_string(),
            agent: config.into(),
        })
    }

    /// Base URL this client talks to.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Resolves the FairPlay HLS master playlist URL for `adam_id`.
    pub fn get_m3u8(&self, adam_id: &str, token: &CancellationToken) -> Result<String> {
        token.check()?;
        let endpoint = format!("/m3u8?adamId={}", percent_encode(adam_id));
        let data = self.get_data(&endpoint, token)?;
        let m3u8 = data
            .get("m3u8")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                PurivoxError::DownloadUnavailable(
                    "wrapper-lite /m3u8 returned no playlist URL".into(),
                )
            })?;
        token.check()?;
        Ok(m3u8.to_string())
    }

    /// Fetches the FairPlay decryption template for one key URI of a track.
    pub fn get_key_template(
        &self,
        adam_id: &str,
        uri: &str,
        token: &CancellationToken,
    ) -> Result<Template> {
        token.check()?;
        let key_adam = if uri == PREFETCH_KEY_URI {
            "0"
        } else {
            adam_id
        };
        let endpoint = format!(
            "/key?adamId={}&uri={}",
            percent_encode(key_adam),
            percent_encode(uri)
        );
        let data = self.get_data(&endpoint, token)?;
        token.check()?;
        let mut template_fields = serde_json::Map::new();
        for field in ["ctx", "state", "rcx", "rax", "rdx", "r9", "rbp"] {
            if let Some(value) = data.get(field) {
                template_fields.insert(field.to_string(), value.clone());
            }
        }
        let json = serde_json::to_string(&Value::Object(template_fields))
            .map_err(|e| PurivoxError::Internal(e.to_string()))?;
        temari::template::template_from_json(&json)
            .map_err(|e| PurivoxError::DownloadUnavailable(format!("invalid key template: {e}")))
    }

    fn get_data(&self, endpoint: &str, token: &CancellationToken) -> Result<Value> {
        token.check()?;
        let url = format!("{}{}", self.base_url, endpoint);
        let mut resp = self
            .agent
            .get(&url)
            .header("Accept", "application/json")
            .call()
            .map_err(|e| {
                PurivoxError::DownloadUnavailable(format!(
                    "wrapper-lite is not reachable at {}: {e}",
                    self.base_url
                ))
            })?;
        token.check()?;
        let status = resp.status().as_u16();
        let body = resp.body_mut().read_to_string().map_err(|e| {
            PurivoxError::DownloadUnavailable(format!("wrapper-lite response error: {e}"))
        })?;
        let endpoint_path = endpoint.split('?').next().unwrap_or(endpoint);
        if status != 200 {
            let detail = body.trim();
            return Err(PurivoxError::DownloadUnavailable(if detail.is_empty() {
                format!("wrapper-lite {endpoint_path} returned HTTP {status}")
            } else {
                format!("wrapper-lite {endpoint_path} returned HTTP {status}: {detail}")
            }));
        }
        let value: Value = serde_json::from_str(&body).map_err(|e| {
            PurivoxError::DownloadUnavailable(format!(
                "wrapper-lite {endpoint_path} returned invalid JSON: {e}"
            ))
        })?;
        parse_envelope_data(value, endpoint_path)
    }
}

fn parse_envelope_data(value: Value, endpoint: &str) -> Result<Value> {
    let code = value.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code != 0 {
        let msg = value
            .get("msg")
            .and_then(Value::as_str)
            .unwrap_or("unknown error");
        return Err(PurivoxError::DownloadUnavailable(format!(
            "wrapper-lite {endpoint} failed (code {code}): {msg}"
        )));
    }
    Ok(value.get("data").cloned().unwrap_or(Value::Null))
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_wrapper_urls() {
        assert!(WrapperLiteClient::new("http://127.0.0.1:12340/").is_ok());
        assert!(WrapperLiteClient::new("https://wrapper.example").is_ok());
        assert!(WrapperLiteClient::new("").is_err());
        assert!(WrapperLiteClient::new("127.0.0.1:12340").is_err());
        assert!(WrapperLiteClient::new("ftp://127.0.0.1").is_err());
    }

    #[test]
    fn envelope_requires_zero_code() {
        let ok = serde_json::json!({"code": 0, "msg": "SUCCESS", "data": {"m3u8": "https://x"}});
        assert_eq!(
            parse_envelope_data(ok, "/m3u8").unwrap()["m3u8"],
            "https://x"
        );
        let err = serde_json::json!({"code": 404, "msg": "failed to get m3u8"});
        let msg = parse_envelope_data(err, "/m3u8").unwrap_err().to_string();
        assert!(msg.contains("failed to get m3u8"));
    }

    #[test]
    fn encodes_query_values() {
        assert_eq!(
            percent_encode("skd://itunes.apple.com/123/s1/e1"),
            "skd%3A%2F%2Fitunes.apple.com%2F123%2Fs1%2Fe1"
        );
    }
}
