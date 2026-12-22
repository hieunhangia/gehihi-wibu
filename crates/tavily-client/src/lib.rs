use std::fmt;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const DEFAULT_TAVILY_API_URL: &str = "https://api.tavily.com/search";
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
pub const MAX_RESULTS: usize = 4;
pub const MAX_CONTENT_CHARS: usize = 450;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResultItem {
    pub title: String,
    pub url: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebSearchResponse {
    pub query: String,
    pub answer: Option<String>,
    pub results: Vec<SearchResultItem>,
}

#[derive(Clone)]
pub struct TavilyClient {
    http: reqwest::Client,
    api_key: String,
    api_url: String,
}

impl fmt::Debug for TavilyClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TavilyClient")
            .field("api_key", &"[REDACTED]")
            .field("api_url", &self.api_url)
            .finish()
    }
}

#[derive(Debug, Deserialize)]
struct RawTavilyResponse {
    query: Option<String>,
    answer: Option<String>,
    #[serde(default)]
    results: Vec<RawTavilyResult>,
}

#[derive(Debug, Deserialize)]
struct RawTavilyResult {
    #[serde(default)]
    title: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    content: String,
}

impl TavilyClient {
    /// Construct a new Tavily search client, rejecting blank credentials or URLs.
    pub fn new(api_key: impl Into<String>, api_url: impl Into<String>) -> Result<Self> {
        let api_key = api_key.into();
        let api_key = api_key.trim();
        if api_key.is_empty() {
            bail!("Tavily API key must not be empty");
        }

        let api_url = api_url.into();
        let api_url = api_url.trim();
        if api_url.is_empty() {
            bail!("Tavily API URL must not be empty");
        }

        // Ensure a rustls CryptoProvider is installed once before reqwest builds TLS state.
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            #[allow(deprecated)]
            let _ = rustls::crypto::ring::default_provider().install_default();
        }

        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .context("failed to build Tavily HTTP client")?;

        Ok(Self {
            http,
            api_key: api_key.to_string(),
            api_url: api_url.to_string(),
        })
    }

    /// Execute a Tavily web search for the given query.
    pub async fn search(&self, query: &str) -> Result<WebSearchResponse> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            bail!("search query must not be empty");
        }

        let body = json!({
            "query": trimmed,
            "search_depth": "basic",
            "topic": "general",
            "max_results": MAX_RESULTS,
            "include_answer": true,
        });

        let response = self
            .http
            .post(&self.api_url)
            .bearer_auth(&self.api_key)
            .json(&body)
            .send()
            .await
            .context("Tavily search HTTP request failed")?;

        let status = response.status();
        if !status.is_success() {
            bail!("Tavily search failed with HTTP status {status}");
        }

        let raw: RawTavilyResponse = response
            .json()
            .await
            .context("failed to parse Tavily search JSON response")?;

        let results = raw
            .results
            .into_iter()
            .map(|item| SearchResultItem {
                title: item.title,
                url: item.url,
                content: truncate_at_char_boundary(&item.content, MAX_CONTENT_CHARS),
            })
            .collect();

        Ok(WebSearchResponse {
            query: raw.query.unwrap_or_else(|| trimmed.to_string()),
            answer: raw.answer.filter(|a| !a.trim().is_empty()),
            results,
        })
    }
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

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::Mutex;

    use super::*;

    #[derive(Debug, Default)]
    struct CapturedRequest {
        authorization: Option<String>,
        body: Vec<u8>,
    }

    async fn spawn_mock_server(
        status_line: &str,
        response_body: String,
    ) -> (String, Arc<Mutex<Option<CapturedRequest>>>, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = Arc::new(Mutex::new(None));
        let captured_clone = Arc::clone(&captured);
        let status_line = status_line.to_string();

        let handle = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];

            let header_end = loop {
                let n = socket.read(&mut chunk).await.unwrap();
                assert!(n > 0, "unexpected EOF before HTTP headers");
                buf.extend_from_slice(&chunk[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            };

            let header_str = std::str::from_utf8(&buf[..header_end]).unwrap();
            let mut content_length: usize = 0;
            let mut authorization = None;
            for line in header_str.lines() {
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
                let n = socket.read(&mut chunk).await.unwrap();
                assert!(n > 0, "unexpected EOF while reading body");
                buf.extend_from_slice(&chunk[..n]);
            }

            let body = buf[header_end..header_end + content_length].to_vec();
            *captured_clone.lock().await = Some(CapturedRequest {
                authorization,
                body,
            });

            let response = format!(
                "{status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response_body.len(),
                response_body
            );
            socket.write_all(response.as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();
        });

        (format!("http://{addr}/search"), captured, handle)
    }

    #[test]
    fn truncate_at_char_boundary_handles_edge_cases_and_utf8() {
        assert_eq!(truncate_at_char_boundary("", 5), "");
        assert_eq!(truncate_at_char_boundary("abc", 5), "abc");
        assert_eq!(truncate_at_char_boundary("abcde", 5), "abcde");
        assert_eq!(truncate_at_char_boundary("abcdef", 5), "abcde...");
        assert_eq!(truncate_at_char_boundary("abc  def", 5), "abc...");
        assert_eq!(truncate_at_char_boundary("Tiếng Việt", 10), "Tiếng Việt");
        assert_eq!(truncate_at_char_boundary("Tiếng Việt ơi", 10), "Tiếng Việt...");
        assert_eq!(truncate_at_char_boundary("á à ả ã ạ", 9), "á à ả ã ạ");
        assert_eq!(truncate_at_char_boundary("á à ả ã ạ", 5), "á à ả...");
        assert_eq!(truncate_at_char_boundary("á à ả ã ạ", 6), "á à ả...");
    }

    #[test]
    fn debug_redacts_api_key() {
        let client = TavilyClient::new("tvly-secret-123", "https://api.tavily.com/search").unwrap();
        let dbg = format!("{client:?}");
        assert!(!dbg.contains("tvly-secret-123"));
        assert!(dbg.contains("[REDACTED]"));
        assert!(dbg.contains("https://api.tavily.com/search"));
    }

    #[tokio::test]
    async fn rejects_blank_api_key_url_and_query() {
        assert!(TavilyClient::new("   ", "https://api.tavily.com/search").is_err());
        assert!(TavilyClient::new("tvly-key", "  \t ").is_err());

        let client = TavilyClient::new("tvly-key", "https://api.tavily.com/search").unwrap();
        assert!(client.search("   \n ").await.is_err());
    }

    #[tokio::test]
    async fn search_sends_bearer_auth_json_body_and_truncates_utf8() {
        let long_vi_content = "Tiếng Việt có dấu á à ả ã ạ đ ệ ộ ".repeat(20);
        assert!(long_vi_content.chars().count() > MAX_CONTENT_CHARS);

        let payload = json!({
            "query": "thời tiết Hà Nội",
            "answer": "Trời mát mẻ.",
            "results": [
                {
                    "title": "Dự báo",
                    "url": "https://example.com/weather",
                    "content": long_vi_content
                },
                {
                    "title": "Ngắn",
                    "url": "https://example.com/short",
                    "content": "Nội dung ngắn"
                }
            ]
        })
        .to_string();

        let (url, captured, handle) = spawn_mock_server("HTTP/1.1 200 OK", payload).await;
        let client = TavilyClient::new("tvly-my-secret", url).unwrap();

        let res = client.search("  thời tiết Hà Nội  ").await.unwrap();
        handle.await.unwrap();

        let req = captured.lock().await.take().unwrap();
        assert_eq!(req.authorization.as_deref(), Some("Bearer tvly-my-secret"));
        let sent_json: serde_json::Value = serde_json::from_slice(&req.body).unwrap();
        assert_eq!(
            sent_json,
            json!({
                "query": "thời tiết Hà Nội",
                "search_depth": "basic",
                "topic": "general",
                "max_results": MAX_RESULTS,
                "include_answer": true,
            })
        );

        assert_eq!(res.query, "thời tiết Hà Nội");
        assert_eq!(res.answer.as_deref(), Some("Trời mát mẻ."));
        assert_eq!(res.results.len(), 2);
        assert!(res.results[0].content.ends_with("..."));
        assert!(res.results[0].content.chars().count() <= MAX_CONTENT_CHARS + 3);
        assert_eq!(res.results[1].content, "Nội dung ngắn");
    }

    #[tokio::test]
    async fn non_2xx_status_returns_error_without_leaking_api_key() {
        let (url, _captured, handle) =
            spawn_mock_server("HTTP/1.1 502 Bad Gateway", r#"{"error":"bad"}"#.to_string()).await;
        let secret = "tvly-top-secret-key-xyz";
        let client = TavilyClient::new(secret, url).unwrap();

        let err = client.search("tin tức").await.unwrap_err();
        handle.await.unwrap();

        let msg = err.to_string();
        assert!(msg.contains("502"));
        assert!(!msg.contains(secret));
    }
}
