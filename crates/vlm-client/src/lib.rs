pub mod models;

use std::fmt;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use serde_json::Value;
use tracing::debug;

pub use models::{GroundingModelAdapter, GroundingProfile};

pub const DEFAULT_VLM_TIMEOUT: Duration = Duration::from_secs(15);

const MAX_ERROR_BODY_CHARS: usize = 300;
const SUPPORTED_MIME_TYPES: &[&str] = &["image/jpeg", "image/png", "image/webp"];

#[derive(Clone)]
pub struct VlmClientConfig {
    pub profile: GroundingProfile,
    pub base_url: String,
    pub model: Option<String>,
    pub api_key: Option<String>,
    pub timeout: Duration,
}

impl fmt::Debug for VlmClientConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VlmClientConfig")
            .field("profile", &self.profile)
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("timeout", &self.timeout)
            .finish()
    }
}

#[derive(Debug, Clone)]
pub struct GroundingRequest<'a> {
    pub target: &'a str,
    pub context: Option<&'a str>,
    pub image_bytes: &'a [u8],
    pub mime_type: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GroundingPoint {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GroundingResult {
    pub found: bool,
    pub point: Option<GroundingPoint>,
    pub reason: Option<String>,
}

#[derive(Clone)]
pub struct VlmClient {
    http: reqwest::Client,
    adapter: &'static dyn GroundingModelAdapter,
    base_url: String,
    model: String,
    api_key: Option<String>,
}

impl fmt::Debug for VlmClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VlmClient")
            .field("profile", &self.adapter.profile())
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

impl VlmClient {
    pub fn new(config: VlmClientConfig) -> Result<Self> {
        let base_url = validate_base_url(&config.base_url)?;

        let model = config
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| config.profile.default_model_name().to_string());

        let api_key = config
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        if config.timeout.is_zero() {
            bail!("VLM request timeout must be greater than zero");
        }

        let http = reqwest::Client::builder()
            .timeout(config.timeout)
            .build()
            .context("failed to build VLM HTTP client")?;

        Ok(Self {
            http,
            adapter: config.profile.adapter(),
            base_url,
            model,
            api_key,
        })
    }

    pub async fn locate(&self, req: &GroundingRequest<'_>) -> Result<GroundingResult> {
        validate_request(req)?;

        let mime_type = req.mime_type.trim();
        let encoded_image = BASE64_STANDARD.encode(req.image_bytes);
        let data_url = format!("data:{mime_type};base64,{encoded_image}");
        let body = self
            .adapter
            .build_request_body(&self.model, req, &data_url);

        let url = if self.base_url.ends_with("/chat/completions") {
            self.base_url.clone()
        } else {
            format!("{}/chat/completions", self.base_url)
        };

        debug!(
            profile = self.adapter.profile().canonical_id(),
            model = %self.model,
            has_api_key = self.api_key.is_some(),
            "sending VLM grounding request"
        );

        let mut request = self.http.post(&url).json(&body);
        if let Some(api_key) = self.api_key.as_deref() {
            request = request.bearer_auth(api_key);
        }

        let response = request
            .send()
            .await
            .context("VLM HTTP request failed")?;

        let status = response.status();
        let text = response
            .text()
            .await
            .context("failed to read VLM response body")?;

        if !status.is_success() {
            bail!(
                "VLM request failed with HTTP status {status}: {}",
                format_error_body(&text, self.api_key.as_deref())
            );
        }

        let value: Value =
            serde_json::from_str(&text).context("failed to parse VLM JSON response envelope")?;
        let raw_text = extract_openai_text(&value)?;
        self.adapter.parse_response(&raw_text)
    }
}

fn validate_base_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let rest = if let Some(after) = trimmed.strip_prefix("https://") {
        after
    } else if let Some(after) = trimmed.strip_prefix("http://") {
        after
    } else {
        bail!("VLM base_url must start with http:// or https://");
    };

    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = match authority.split_once(':') {
        Some((h, _port)) => h,
        None => authority,
    };
    if host.is_empty() || host.chars().any(char::is_whitespace) {
        bail!("VLM base_url must contain a non-empty host");
    }

    Ok(trimmed.to_string())
}

fn validate_request(req: &GroundingRequest<'_>) -> Result<()> {
    if req.target.trim().is_empty() {
        bail!("grounding target must not be empty");
    }
    if req.image_bytes.is_empty() {
        bail!("grounding image_bytes must not be empty");
    }
    let mime = req.mime_type.trim();
    if !SUPPORTED_MIME_TYPES.contains(&mime) {
        bail!("unsupported grounding mime_type: {mime}");
    }
    Ok(())
}

fn extract_openai_text(value: &Value) -> Result<String> {
    let content = value
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .context("VLM response missing choices[0].message.content")?;

    let text = match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => {
            let mut out = String::new();
            for part in parts {
                if part.get("type").and_then(Value::as_str) == Some("text")
                    && let Some(segment) = part.get("text").and_then(Value::as_str)
                {
                    out.push_str(segment);
                }
            }
            out
        }
        _ => bail!("VLM message content must be a string or array of parts"),
    };

    if text.trim().is_empty() {
        bail!("VLM response contained empty text content");
    }
    Ok(text)
}

fn format_error_body(body: &str, api_key: Option<&str>) -> String {
    let sanitized = match api_key {
        Some(key) if !key.is_empty() => body.replace(key, "[REDACTED]"),
        _ => body.to_string(),
    };
    truncate_at_char_boundary(sanitized.trim(), MAX_ERROR_BODY_CHARS)
}

fn truncate_at_char_boundary(input: &str, max_chars: usize) -> String {
    match input.char_indices().nth(max_chars) {
        None => input.to_string(),
        Some((cutoff_byte, _)) => format!("{}...", input[..cutoff_byte].trim_end()),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::Mutex;

    use super::*;

    #[derive(Debug, Default)]
    struct CapturedRequest {
        path: String,
        authorization: Option<String>,
        body: Vec<u8>,
    }

    async fn spawn_mock_server(
        status_line: &str,
        response_body: String,
        delay: Duration,
    ) -> (
        String,
        Arc<Mutex<Option<CapturedRequest>>>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = Arc::new(Mutex::new(None));
        let captured_clone = Arc::clone(&captured);
        let status_line = status_line.to_string();

        let handle = tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];

            let header_end = loop {
                let Ok(n) = socket.read(&mut chunk).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                buf.extend_from_slice(&chunk[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            };

            let header_str = std::str::from_utf8(&buf[..header_end]).unwrap();
            let mut lines = header_str.lines();
            let request_line = lines.next().unwrap_or("");
            let path = request_line
                .split_whitespace()
                .nth(1)
                .unwrap_or("")
                .to_string();

            let mut content_length: usize = 0;
            let mut authorization = None;
            for line in lines {
                if let Some((name, val)) = line.split_once(':') {
                    let lower = name.trim().to_ascii_lowercase();
                    if lower == "content-length" {
                        content_length = val.trim().parse().unwrap_or(0);
                    } else if lower == "authorization" {
                        authorization = Some(val.trim().to_string());
                    }
                }
            }

            while buf.len() < header_end + content_length {
                let Ok(n) = socket.read(&mut chunk).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                buf.extend_from_slice(&chunk[..n]);
            }

            let body = buf[header_end..header_end + content_length].to_vec();
            *captured_clone.lock().await = Some(CapturedRequest {
                path,
                authorization,
                body,
            });

            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }

            let response = format!(
                "{status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response_body.len(),
                response_body
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.shutdown().await;
        });

        (format!("http://{addr}"), captured, handle)
    }

    #[test]
    fn config_validation_and_debug_redaction() {
        let cfg = VlmClientConfig {
            profile: GroundingProfile::Holo3_1,
            base_url: "http://127.0.0.1:8000/v1".to_string(),
            model: None,
            api_key: Some("super-secret-vlm-key".to_string()),
            timeout: DEFAULT_VLM_TIMEOUT,
        };
        let cfg_dbg = format!("{cfg:?}");
        assert!(!cfg_dbg.contains("super-secret-vlm-key"));
        assert!(cfg_dbg.contains("[REDACTED]"));

        let client = VlmClient::new(cfg).unwrap();
        let client_dbg = format!("{client:?}");
        assert!(!client_dbg.contains("super-secret-vlm-key"));
        assert!(client_dbg.contains("[REDACTED]"));

        assert!(
            VlmClient::new(VlmClientConfig {
                profile: GroundingProfile::Lfm3Vl,
                base_url: "ftp://example.com".to_string(),
                model: None,
                api_key: None,
                timeout: DEFAULT_VLM_TIMEOUT,
            })
            .is_err()
        );
        assert!(
            VlmClient::new(VlmClientConfig {
                profile: GroundingProfile::Lfm3Vl,
                base_url: "http://".to_string(),
                model: None,
                api_key: None,
                timeout: DEFAULT_VLM_TIMEOUT,
            })
            .is_err()
        );
        assert!(
            VlmClient::new(VlmClientConfig {
                profile: GroundingProfile::Lfm3Vl,
                base_url: "http://127.0.0.1:8000/v1".to_string(),
                model: None,
                api_key: None,
                timeout: Duration::ZERO,
            })
            .is_err()
        );
    }

    #[tokio::test]
    async fn locate_lfm3_without_api_key_uses_default_model_and_omits_auth() {
        let response_body = json!({
            "choices": [{
                "message": {
                    "content": r#"<think>looking</think>[{"point_2d":[500,250],"label":"save"}]"#
                }
            }]
        })
        .to_string();
        let (base_url, captured, handle) =
            spawn_mock_server("HTTP/1.1 200 OK", response_body, Duration::ZERO).await;

        let client = VlmClient::new(VlmClientConfig {
            profile: GroundingProfile::Lfm3Vl,
            base_url: format!("{base_url}/v1"),
            model: Some("   ".to_string()),
            api_key: None,
            timeout: DEFAULT_VLM_TIMEOUT,
        })
        .unwrap();

        let res = client
            .locate(&GroundingRequest {
                target: "Save",
                context: Some("toolbar"),
                image_bytes: b"fake-png",
                mime_type: "image/png",
            })
            .await
            .unwrap();
        handle.await.unwrap();

        assert_eq!(
            res,
            GroundingResult {
                found: true,
                point: Some(GroundingPoint { x: 0.5, y: 0.25 }),
                reason: Some("save".to_string()),
            }
        );

        let req = captured.lock().await.take().unwrap();
        assert_eq!(req.path, "/v1/chat/completions");
        assert_eq!(req.authorization, None);
        let sent: Value = serde_json::from_slice(&req.body).unwrap();
        assert_eq!(sent["model"], "LiquidAI/LFM3-VL-2B");
        assert_eq!(sent["messages"][0]["content"][0]["type"], "image_url");
    }

    #[tokio::test]
    async fn locate_holo3_1_with_bearer_key_and_custom_model_override() {
        let response_body = json!({
            "choices": [{
                "message": {
                    "content": [
                        { "type": "text", "text": r#"{"x":485,"y":201}"# }
                    ]
                }
            }]
        })
        .to_string();
        let (base_url, captured, handle) =
            spawn_mock_server("HTTP/1.1 200 OK", response_body, Duration::ZERO).await;

        let client = VlmClient::new(VlmClientConfig {
            profile: GroundingProfile::Holo3_1,
            base_url: format!("{base_url}/v1/chat/completions"),
            model: Some("my-local-holo3.1".to_string()),
            api_key: Some("secret-bearer".to_string()),
            timeout: DEFAULT_VLM_TIMEOUT,
        })
        .unwrap();

        let res = client
            .locate(&GroundingRequest {
                target: "Close",
                context: None,
                image_bytes: b"fake-jpg",
                mime_type: "image/jpeg",
            })
            .await
            .unwrap();
        handle.await.unwrap();

        assert_eq!(
            res,
            GroundingResult {
                found: true,
                point: Some(GroundingPoint { x: 0.485, y: 0.201 }),
                reason: None,
            }
        );

        let req = captured.lock().await.take().unwrap();
        assert_eq!(req.path, "/v1/chat/completions");
        assert_eq!(req.authorization.as_deref(), Some("Bearer secret-bearer"));
        let sent: Value = serde_json::from_slice(&req.body).unwrap();
        assert_eq!(sent["model"], "my-local-holo3.1");
        assert_eq!(sent["response_format"]["type"], "json_schema");
    }

    #[tokio::test]
    async fn non_2xx_redacts_api_key_and_timeout_errors() {
        let secret = "super-secret-error-key";
        let (base_url, _captured, handle) = spawn_mock_server(
            "HTTP/1.1 401 Unauthorized",
            format!(r#"{{"error":"bad key {secret}"}}"#),
            Duration::ZERO,
        )
        .await;

        let client = VlmClient::new(VlmClientConfig {
            profile: GroundingProfile::Holo3_1,
            base_url,
            model: None,
            api_key: Some(secret.to_string()),
            timeout: DEFAULT_VLM_TIMEOUT,
        })
        .unwrap();

        let err = client
            .locate(&GroundingRequest {
                target: "btn",
                context: None,
                image_bytes: b"img",
                mime_type: "image/webp",
            })
            .await
            .unwrap_err();
        handle.await.unwrap();

        let msg = err.to_string();
        assert!(msg.contains("401"));
        assert!(!msg.contains(secret));
        assert!(msg.contains("[REDACTED]"));

        let (slow_url, _captured, slow_handle) = spawn_mock_server(
            "HTTP/1.1 200 OK",
            json!({"choices":[{"message":{"content":"[]"}}]}).to_string(),
            Duration::from_millis(250),
        )
        .await;

        let fast_client = VlmClient::new(VlmClientConfig {
            profile: GroundingProfile::Lfm3Vl,
            base_url: slow_url,
            model: None,
            api_key: None,
            timeout: Duration::from_millis(50),
        })
        .unwrap();

        let err = fast_client
            .locate(&GroundingRequest {
                target: "btn",
                context: None,
                image_bytes: b"img",
                mime_type: "image/png",
            })
            .await
            .unwrap_err();
        let _ = slow_handle.await;
        assert!(err.to_string().contains("VLM HTTP request failed"));
    }
}
