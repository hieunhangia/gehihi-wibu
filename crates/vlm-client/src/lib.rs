use std::fmt;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use serde_json::{Value, json};
use tracing::debug;

pub const DEFAULT_GEMINI_API_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";
pub const DEFAULT_OPENAI_API_BASE_URL: &str = "https://api.openai.com/v1";
pub const DEFAULT_VLM_TIMEOUT: Duration = Duration::from_secs(15);

const MAX_ERROR_BODY_CHARS: usize = 300;
const SUPPORTED_MIME_TYPES: &[&str] = &["image/jpeg", "image/png", "image/webp"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VlmProvider {
    Gemini,
    OpenAiCompatible,
}

impl VlmProvider {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "gemini" | "google" | "google_ai_studio" => Some(Self::Gemini),
            "openai" | "openai_compatible" | "openai-compatible" | "local" => {
                Some(Self::OpenAiCompatible)
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CoordMode {
    #[default]
    Normalized1000,
    Pixels,
}

impl CoordMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "normalized_1000" | "normalized1000" | "1000" => Some(Self::Normalized1000),
            "pixels" | "pixel" => Some(Self::Pixels),
            _ => None,
        }
    }
}

#[derive(Clone)]
pub struct VlmClientConfig {
    pub provider: VlmProvider,
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
    pub coord_mode: CoordMode,
    pub timeout: Duration,
}

impl fmt::Debug for VlmClientConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VlmClientConfig")
            .field("provider", &self.provider)
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("model", &self.model)
            .field("coord_mode", &self.coord_mode)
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
    pub image_width: u32,
    pub image_height: u32,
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
    pub confidence: Option<f32>,
    pub reason: Option<String>,
}

#[derive(Clone)]
pub struct VlmClient {
    http: reqwest::Client,
    provider: VlmProvider,
    base_url: String,
    api_key: Option<String>,
    model: String,
    coord_mode: CoordMode,
}

impl fmt::Debug for VlmClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VlmClient")
            .field("provider", &self.provider)
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("model", &self.model)
            .field("coord_mode", &self.coord_mode)
            .finish()
    }
}

impl VlmClient {
    pub fn new(config: VlmClientConfig) -> Result<Self> {
        let base_url = validate_base_url(&config.base_url)?;

        let model = config.model.trim();
        if model.is_empty() {
            bail!("VLM model must not be empty");
        }

        let api_key = config
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        if config.provider == VlmProvider::Gemini && api_key.is_none() {
            bail!("Gemini VLM provider requires a non-empty api_key");
        }

        if config.timeout.is_zero() {
            bail!("VLM request timeout must be greater than zero");
        }

        let http = reqwest::Client::builder()
            .timeout(config.timeout)
            .build()
            .context("failed to build VLM HTTP client")?;

        Ok(Self {
            http,
            provider: config.provider,
            base_url,
            api_key,
            model: model.to_string(),
            coord_mode: config.coord_mode,
        })
    }

    pub async fn locate(&self, req: &GroundingRequest<'_>) -> Result<GroundingResult> {
        validate_request(req)?;

        let target = req.target.trim();
        let context = req.context.map(str::trim).filter(|s| !s.is_empty());
        let mime_type = req.mime_type.trim();
        let prompt = build_prompt(
            target,
            context,
            self.coord_mode,
            req.image_width,
            req.image_height,
        );
        let encoded_image = BASE64_STANDARD.encode(req.image_bytes);

        let raw_text = match self.provider {
            VlmProvider::Gemini => {
                self.send_gemini_request(&prompt, mime_type, &encoded_image)
                    .await?
            }
            VlmProvider::OpenAiCompatible => {
                self.send_openai_request(&prompt, mime_type, &encoded_image)
                    .await?
            }
        };

        parse_grounding_response(&raw_text, self.coord_mode, req.image_width, req.image_height)
    }

    async fn send_gemini_request(
        &self,
        prompt: &str,
        mime_type: &str,
        encoded_image: &str,
    ) -> Result<String> {
        let api_key = self
            .api_key
            .as_deref()
            .context("Gemini API key missing unexpectedly")?;
        let url = format!("{}/models/{}:generateContent", self.base_url, self.model);
        let body = json!({
            "contents": [{
                "role": "user",
                "parts": [
                    { "text": prompt },
                    {
                        "inlineData": {
                            "mimeType": mime_type,
                            "data": encoded_image,
                        }
                    }
                ]
            }],
            "generationConfig": {
                "temperature": 0.0,
                "responseMimeType": "application/json",
            }
        });

        debug!(provider = "gemini", model = %self.model, "sending VLM grounding request");

        let response = self
            .http
            .post(&url)
            .header("x-goog-api-key", api_key)
            .json(&body)
            .send()
            .await
            .context("Gemini VLM HTTP request failed")?;

        let status = response.status();
        let text = response
            .text()
            .await
            .context("failed to read Gemini VLM response body")?;

        if !status.is_success() {
            bail!(
                "Gemini VLM request failed with HTTP status {status}: {}",
                format_error_body(&text, self.api_key.as_deref())
            );
        }

        let value: Value =
            serde_json::from_str(&text).context("failed to parse Gemini VLM JSON envelope")?;
        extract_gemini_text(&value)
    }

    async fn send_openai_request(
        &self,
        prompt: &str,
        mime_type: &str,
        encoded_image: &str,
    ) -> Result<String> {
        let url = if self.base_url.ends_with("/chat/completions") {
            self.base_url.clone()
        } else {
            format!("{}/chat/completions", self.base_url)
        };
        let data_url = format!("data:{mime_type};base64,{encoded_image}");
        let body = json!({
            "model": self.model,
            "temperature": 0.0,
            "messages": [{
                "role": "user",
                "content": [
                    { "type": "text", "text": prompt },
                    {
                        "type": "image_url",
                        "image_url": { "url": data_url }
                    }
                ]
            }]
        });

        debug!(
            provider = "openai_compatible",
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
            .context("OpenAI-compatible VLM HTTP request failed")?;

        let status = response.status();
        let text = response
            .text()
            .await
            .context("failed to read OpenAI-compatible VLM response body")?;

        if !status.is_success() {
            bail!(
                "OpenAI-compatible VLM request failed with HTTP status {status}: {}",
                format_error_body(&text, self.api_key.as_deref())
            );
        }

        let value: Value = serde_json::from_str(&text)
            .context("failed to parse OpenAI-compatible VLM JSON envelope")?;
        extract_openai_text(&value)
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
    if req.image_width == 0 || req.image_height == 0 {
        bail!("grounding image dimensions must be greater than zero");
    }
    let mime = req.mime_type.trim();
    if !SUPPORTED_MIME_TYPES.contains(&mime) {
        bail!("unsupported grounding mime_type: {mime}");
    }
    Ok(())
}

fn build_prompt(
    target: &str,
    context: Option<&str>,
    coord_mode: CoordMode,
    image_width: u32,
    image_height: u32,
) -> String {
    let mut prompt = String::new();
    match coord_mode {
        CoordMode::Normalized1000 => {
            prompt.push_str("Locate the UI element described below in the provided screenshot.\n");
        }
        CoordMode::Pixels => {
            prompt.push_str(&format!(
                "Locate the UI element described below in the provided screenshot ({image_width}x{image_height} pixels).\n"
            ));
        }
    }

    prompt.push_str(&format!("Target: {target}\n"));
    if let Some(ctx) = context {
        prompt.push_str(&format!("Context: {ctx}\n"));
    }

    prompt.push_str(
        "Return ONLY a single JSON object with no markdown fences or extra commentary:\n",
    );
    match coord_mode {
        CoordMode::Normalized1000 => {
            prompt.push_str(
                r#"If found: {"found":true,"x":<0..1000>,"y":<0..1000>,"confidence":<0.0..1.0>,"reason":"<short>"}"#,
            );
            prompt.push_str("\nOrigin is top-left (0,0) and bottom-right is (1000,1000).\n");
        }
        CoordMode::Pixels => {
            prompt.push_str(&format!(
                r#"If found: {{"found":true,"x":<0..{image_width}>,"y":<0..{image_height}>,"confidence":<0.0..1.0>,"reason":"<short>"}}"#
            ));
            prompt.push_str(&format!(
                "\nOrigin is top-left (0,0) and bottom-right is ({image_width},{image_height}) in pixels.\n"
            ));
        }
    }
    prompt.push_str(r#"If not found: {"found":false,"reason":"<why>"}"#);
    prompt
}

fn extract_gemini_text(value: &Value) -> Result<String> {
    let parts = value
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .and_then(|c| c.get("content"))
        .and_then(|c| c.get("parts"))
        .and_then(Value::as_array)
        .context("Gemini VLM response missing candidates[0].content.parts")?;

    let mut out = String::new();
    for part in parts {
        if let Some(text) = part.get("text").and_then(Value::as_str) {
            out.push_str(text);
        }
    }

    if out.trim().is_empty() {
        bail!("Gemini VLM response contained empty text content");
    }
    Ok(out)
}

fn extract_openai_text(value: &Value) -> Result<String> {
    let content = value
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .context("OpenAI-compatible VLM response missing choices[0].message.content")?;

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
        _ => bail!("OpenAI-compatible VLM message content must be a string or array of parts"),
    };

    if text.trim().is_empty() {
        bail!("OpenAI-compatible VLM response contained empty text content");
    }
    Ok(text)
}

pub(crate) fn parse_grounding_response(
    raw: &str,
    coord_mode: CoordMode,
    image_width: u32,
    image_height: u32,
) -> Result<GroundingResult> {
    let stripped = strip_markdown_fences(raw.trim());
    let json_slice = extract_first_json_object(stripped)
        .context("no JSON object found in VLM grounding response")?;
    let value: Value =
        serde_json::from_str(json_slice).context("failed to parse VLM grounding JSON object")?;
    let obj = value
        .as_object()
        .context("VLM grounding JSON payload must be an object")?;

    let confidence = obj
        .get("confidence")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(0.0, 1.0) as f32);

    let reason = obj
        .get("reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let has_xy = obj.contains_key("x") || obj.contains_key("y");
    let has_box = obj.contains_key("box_2d");

    let found = match obj.get("found") {
        Some(Value::Bool(b)) => *b,
        Some(_) => bail!("VLM grounding field 'found' must be a boolean"),
        None if has_xy || has_box => true,
        None => bail!("VLM grounding response missing 'found' field and coordinates"),
    };

    if !found {
        return Ok(GroundingResult {
            found: false,
            point: None,
            confidence,
            reason,
        });
    }

    let (raw_x, raw_y) = if has_xy {
        let x = obj
            .get("x")
            .and_then(Value::as_f64)
            .context("VLM grounding response missing numeric 'x'")?;
        let y = obj
            .get("y")
            .and_then(Value::as_f64)
            .context("VLM grounding response missing numeric 'y'")?;
        (x, y)
    } else if let Some(box_val) = obj.get("box_2d") {
        let arr = box_val
            .as_array()
            .filter(|a| a.len() == 4)
            .context("VLM grounding 'box_2d' must be an array of 4 numbers")?;
        let ymin = arr[0]
            .as_f64()
            .context("box_2d[0] (ymin) must be numeric")?;
        let xmin = arr[1]
            .as_f64()
            .context("box_2d[1] (xmin) must be numeric")?;
        let ymax = arr[2]
            .as_f64()
            .context("box_2d[2] (ymax) must be numeric")?;
        let xmax = arr[3]
            .as_f64()
            .context("box_2d[3] (xmax) must be numeric")?;
        if ![ymin, xmin, ymax, xmax].iter().all(|v| v.is_finite()) {
            bail!("VLM grounding 'box_2d' contains non-finite coordinates");
        }
        ((xmin + xmax) / 2.0, (ymin + ymax) / 2.0)
    } else {
        bail!("VLM grounding response reported found=true without 'x'/'y' or 'box_2d'");
    };

    let (x, y) = normalize_point(raw_x, raw_y, coord_mode, image_width, image_height)?;

    Ok(GroundingResult {
        found: true,
        point: Some(GroundingPoint { x, y }),
        confidence,
        reason,
    })
}

fn normalize_point(
    raw_x: f64,
    raw_y: f64,
    coord_mode: CoordMode,
    image_width: u32,
    image_height: u32,
) -> Result<(f64, f64)> {
    if !raw_x.is_finite() || !raw_y.is_finite() {
        bail!("VLM grounding coordinates must be finite");
    }

    let (max_x, max_y) = match coord_mode {
        CoordMode::Normalized1000 => (1000.0, 1000.0),
        CoordMode::Pixels => {
            if image_width == 0 || image_height == 0 {
                bail!("image dimensions must be positive for pixel normalization");
            }
            (image_width as f64, image_height as f64)
        }
    };

    if !(0.0..=max_x).contains(&raw_x) || !(0.0..=max_y).contains(&raw_y) {
        bail!(
            "VLM grounding coordinates ({raw_x}, {raw_y}) out of range for bounds (0..={max_x}, 0..={max_y})"
        );
    }

    Ok((raw_x / max_x, raw_y / max_y))
}

fn strip_markdown_fences(input: &str) -> &str {
    let trimmed = input.trim();
    if let Some(after_open) = trimmed.strip_prefix("```") {
        let after_lang = if let Some(newline_pos) = after_open.find('\n') {
            let lang = after_open[..newline_pos].trim();
            if lang.is_empty() || lang.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                &after_open[newline_pos + 1..]
            } else {
                return trimmed;
            }
        } else {
            return trimmed;
        };

        if let Some(inner) = after_lang.trim_end().strip_suffix("```") {
            return inner.trim();
        }
    }
    trimmed
}

fn extract_first_json_object(input: &str) -> Option<&str> {
    let mut in_string = false;
    let mut escape = false;
    let mut depth = 0usize;
    let mut start = None;

    for (idx, ch) in input.char_indices() {
        if in_string {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }

        match ch {
            '"' => in_string = true,
            '{' => {
                if depth == 0 {
                    start = Some(idx);
                }
                depth += 1;
            }
            '}' if depth > 0 => {
                depth -= 1;
                if depth == 0
                    && let Some(s) = start
                {
                    return Some(&input[s..=idx]);
                }
            }
            _ => {}
        }
    }

    None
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

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::Mutex;

    use super::*;

    #[derive(Debug, Default)]
    struct CapturedRequest {
        path: String,
        authorization: Option<String>,
        x_goog_api_key: Option<String>,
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
            let mut x_goog_api_key = None;
            for line in lines {
                if let Some((name, val)) = line.split_once(':') {
                    let lower = name.trim().to_ascii_lowercase();
                    if lower == "content-length" {
                        content_length = val.trim().parse().unwrap_or(0);
                    } else if lower == "authorization" {
                        authorization = Some(val.trim().to_string());
                    } else if lower == "x-goog-api-key" {
                        x_goog_api_key = Some(val.trim().to_string());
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
                x_goog_api_key,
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
    fn provider_and_coord_mode_parse() {
        assert_eq!(VlmProvider::parse("gemini"), Some(VlmProvider::Gemini));
        assert_eq!(VlmProvider::parse(" Google "), Some(VlmProvider::Gemini));
        assert_eq!(
            VlmProvider::parse("GOOGLE_AI_STUDIO"),
            Some(VlmProvider::Gemini)
        );
        assert_eq!(
            VlmProvider::parse("openai"),
            Some(VlmProvider::OpenAiCompatible)
        );
        assert_eq!(
            VlmProvider::parse("openai_compatible"),
            Some(VlmProvider::OpenAiCompatible)
        );
        assert_eq!(
            VlmProvider::parse("openai-compatible"),
            Some(VlmProvider::OpenAiCompatible)
        );
        assert_eq!(
            VlmProvider::parse("local"),
            Some(VlmProvider::OpenAiCompatible)
        );
        assert_eq!(VlmProvider::parse("anthropic"), None);
        assert_eq!(VlmProvider::parse(""), None);

        assert_eq!(
            CoordMode::parse("normalized_1000"),
            Some(CoordMode::Normalized1000)
        );
        assert_eq!(
            CoordMode::parse(" Normalized1000 "),
            Some(CoordMode::Normalized1000)
        );
        assert_eq!(CoordMode::parse("1000"), Some(CoordMode::Normalized1000));
        assert_eq!(CoordMode::parse("pixels"), Some(CoordMode::Pixels));
        assert_eq!(CoordMode::parse("PIXEL"), Some(CoordMode::Pixels));
        assert_eq!(CoordMode::parse("percent"), None);
    }

    #[test]
    fn client_new_validation_and_debug_redaction() {
        let base_cfg = |provider, base_url: &str, api_key: Option<&str>, model: &str, timeout| {
            VlmClientConfig {
                provider,
                base_url: base_url.to_string(),
                api_key: api_key.map(str::to_string),
                model: model.to_string(),
                coord_mode: CoordMode::Normalized1000,
                timeout,
            }
        };

        // Bad URLs
        assert!(
            VlmClient::new(base_cfg(
                VlmProvider::OpenAiCompatible,
                "ftp://example.com",
                None,
                "qwen-vl",
                Duration::from_secs(5),
            ))
            .is_err()
        );
        assert!(
            VlmClient::new(base_cfg(
                VlmProvider::OpenAiCompatible,
                "https://",
                None,
                "qwen-vl",
                Duration::from_secs(5),
            ))
            .is_err()
        );
        assert!(
            VlmClient::new(base_cfg(
                VlmProvider::OpenAiCompatible,
                "http://:8080/v1",
                None,
                "qwen-vl",
                Duration::from_secs(5),
            ))
            .is_err()
        );

        // Empty model
        assert!(
            VlmClient::new(base_cfg(
                VlmProvider::OpenAiCompatible,
                "http://127.0.0.1:11434/v1",
                None,
                "   ",
                Duration::from_secs(5),
            ))
            .is_err()
        );

        // Gemini missing/whitespace key
        assert!(
            VlmClient::new(base_cfg(
                VlmProvider::Gemini,
                DEFAULT_GEMINI_API_BASE_URL,
                None,
                "gemini-2.5-flash",
                Duration::from_secs(5),
            ))
            .is_err()
        );
        assert!(
            VlmClient::new(base_cfg(
                VlmProvider::Gemini,
                DEFAULT_GEMINI_API_BASE_URL,
                Some("  \t "),
                "gemini-2.5-flash",
                Duration::from_secs(5),
            ))
            .is_err()
        );

        // Zero timeout
        assert!(
            VlmClient::new(base_cfg(
                VlmProvider::OpenAiCompatible,
                "http://127.0.0.1:11434/v1",
                None,
                "qwen-vl",
                Duration::ZERO,
            ))
            .is_err()
        );

        // OpenAI local without key succeeds
        let local = VlmClient::new(base_cfg(
            VlmProvider::OpenAiCompatible,
            "http://127.0.0.1:11434/v1/",
            None,
            "llava",
            Duration::from_secs(5),
        ))
        .unwrap();
        let local_dbg = format!("{local:?}");
        assert!(local_dbg.contains("api_key: None"));

        // Debug redacts key on both config and client
        let secret = "super-secret-vlm-key-999";
        let cfg = base_cfg(
            VlmProvider::Gemini,
            DEFAULT_GEMINI_API_BASE_URL,
            Some(secret),
            "gemini-2.5-flash",
            Duration::from_secs(5),
        );
        let cfg_dbg = format!("{cfg:?}");
        assert!(!cfg_dbg.contains(secret));
        assert!(cfg_dbg.contains("[REDACTED]"));

        let client = VlmClient::new(cfg).unwrap();
        let client_dbg = format!("{client:?}");
        assert!(!client_dbg.contains(secret));
        assert!(client_dbg.contains("[REDACTED]"));
    }

    #[tokio::test]
    async fn locate_validates_request_before_http() {
        let client = VlmClient::new(VlmClientConfig {
            provider: VlmProvider::OpenAiCompatible,
            base_url: "http://127.0.0.1:1/v1".to_string(),
            api_key: None,
            model: "local-vlm".to_string(),
            coord_mode: CoordMode::Normalized1000,
            timeout: Duration::from_secs(2),
        })
        .unwrap();

        let bytes = [1u8, 2, 3];
        assert!(
            client
                .locate(&GroundingRequest {
                    target: "   ",
                    context: None,
                    image_bytes: &bytes,
                    mime_type: "image/png",
                    image_width: 100,
                    image_height: 100,
                })
                .await
                .is_err()
        );
        assert!(
            client
                .locate(&GroundingRequest {
                    target: "OK button",
                    context: None,
                    image_bytes: &[],
                    mime_type: "image/png",
                    image_width: 100,
                    image_height: 100,
                })
                .await
                .is_err()
        );
        assert!(
            client
                .locate(&GroundingRequest {
                    target: "OK button",
                    context: None,
                    image_bytes: &bytes,
                    mime_type: "image/png",
                    image_width: 0,
                    image_height: 100,
                })
                .await
                .is_err()
        );
        assert!(
            client
                .locate(&GroundingRequest {
                    target: "OK button",
                    context: None,
                    image_bytes: &bytes,
                    mime_type: "image/gif",
                    image_width: 100,
                    image_height: 100,
                })
                .await
                .is_err()
        );
    }

    #[test]
    fn parse_grounding_response_covers_formats_and_errors() {
        // Clean JSON
        let r = parse_grounding_response(
            r#"{"found":true,"x":250,"y":750,"confidence":0.9,"reason":"Submit button"}"#,
            CoordMode::Normalized1000,
            1920,
            1080,
        )
        .unwrap();
        assert_eq!(
            r,
            GroundingResult {
                found: true,
                point: Some(GroundingPoint { x: 0.25, y: 0.75 }),
                confidence: Some(0.9),
                reason: Some("Submit button".to_string()),
            }
        );

        // Fenced JSON
        let r = parse_grounding_response(
            "```json\n{\"found\":true,\"x\":500,\"y\":500,\"confidence\":1.5}\n```",
            CoordMode::Normalized1000,
            1920,
            1080,
        )
        .unwrap();
        assert_eq!(r.point, Some(GroundingPoint { x: 0.5, y: 0.5 }));
        assert_eq!(r.confidence, Some(1.0));

        // JSON embedded in prose with braces inside quoted reason
        let r = parse_grounding_response(
            "Sure, here is the result: {\"found\":true,\"x\":100,\"y\":200,\"reason\":\"icon {home}\"} Hope that helps!",
            CoordMode::Normalized1000,
            1920,
            1080,
        )
        .unwrap();
        assert_eq!(r.point, Some(GroundingPoint { x: 0.1, y: 0.2 }));
        assert_eq!(r.reason.as_deref(), Some("icon {home}"));

        // found: false
        let r = parse_grounding_response(
            r#"{"found":false,"reason":"button not visible"}"#,
            CoordMode::Normalized1000,
            1920,
            1080,
        )
        .unwrap();
        assert_eq!(
            r,
            GroundingResult {
                found: false,
                point: None,
                confidence: None,
                reason: Some("button not visible".to_string()),
            }
        );

        // Gemini box_2d center conversion
        let r = parse_grounding_response(
            r#"{"box_2d":[200,400,400,600],"reason":"card"}"#,
            CoordMode::Normalized1000,
            1920,
            1080,
        )
        .unwrap();
        assert!(r.found);
        assert_eq!(r.point, Some(GroundingPoint { x: 0.5, y: 0.3 }));

        // Pixels normalization
        let r = parse_grounding_response(
            r#"{"found":true,"x":960,"y":270}"#,
            CoordMode::Pixels,
            1920,
            1080,
        )
        .unwrap();
        assert_eq!(r.point, Some(GroundingPoint { x: 0.5, y: 0.25 }));

        // Out of range / negative / malformed
        assert!(
            parse_grounding_response(
                r#"{"found":true,"x":1001,"y":100}"#,
                CoordMode::Normalized1000,
                1920,
                1080,
            )
            .is_err()
        );
        assert!(
            parse_grounding_response(
                r#"{"found":true,"x":-5,"y":100}"#,
                CoordMode::Normalized1000,
                1920,
                1080,
            )
            .is_err()
        );
        assert!(
            parse_grounding_response(
                r#"{"found":true,"x":1921,"y":500}"#,
                CoordMode::Pixels,
                1920,
                1080,
            )
            .is_err()
        );
        assert!(
            parse_grounding_response("not json at all", CoordMode::Normalized1000, 100, 100)
                .is_err()
        );
        assert!(
            parse_grounding_response(r#"{"confidence":0.5}"#, CoordMode::Normalized1000, 100, 100)
                .is_err()
        );
    }

    #[tokio::test]
    async fn gemini_locate_sends_expected_request_and_parses_response() {
        let payload = json!({
            "candidates": [{
                "content": {
                    "parts": [
                        { "text": "{\"found\":true,\"x\":400," },
                        { "text": "\"y\":600,\"confidence\":0.85,\"reason\":\"play\"}" }
                    ]
                }
            }]
        })
        .to_string();

        let (base_url, captured, handle) =
            spawn_mock_server("HTTP/1.1 200 OK", payload, Duration::ZERO).await;
        let client = VlmClient::new(VlmClientConfig {
            provider: VlmProvider::Gemini,
            base_url,
            api_key: Some("gem-secret-123".to_string()),
            model: "gemini-2.5-flash".to_string(),
            coord_mode: CoordMode::Normalized1000,
            timeout: Duration::from_secs(5),
        })
        .unwrap();

        let res = client
            .locate(&GroundingRequest {
                target: "Play button",
                context: Some("bottom bar"),
                image_bytes: b"fake-jpeg",
                mime_type: "image/jpeg",
                image_width: 1280,
                image_height: 720,
            })
            .await
            .unwrap();
        handle.await.unwrap();

        let req = captured.lock().await.take().unwrap();
        assert_eq!(req.path, "/models/gemini-2.5-flash:generateContent");
        assert_eq!(req.x_goog_api_key.as_deref(), Some("gem-secret-123"));
        assert!(req.authorization.is_none());

        let sent: Value = serde_json::from_slice(&req.body).unwrap();
        assert_eq!(
            sent["generationConfig"]["responseMimeType"],
            "application/json"
        );
        assert_eq!(
            sent["contents"][0]["parts"][1]["inlineData"]["mimeType"],
            "image/jpeg"
        );
        assert_eq!(
            sent["contents"][0]["parts"][1]["inlineData"]["data"],
            BASE64_STANDARD.encode(b"fake-jpeg")
        );
        let prompt = sent["contents"][0]["parts"][0]["text"].as_str().unwrap();
        assert!(prompt.contains("Play button"));
        assert!(prompt.contains("Context: bottom bar"));

        assert!(res.found);
        assert_eq!(res.point, Some(GroundingPoint { x: 0.4, y: 0.6 }));
        assert_eq!(res.confidence, Some(0.85));
        assert_eq!(res.reason.as_deref(), Some("play"));
    }

    #[tokio::test]
    async fn openai_compatible_with_key_and_string_content() {
        let payload = json!({
            "choices": [{
                "message": {
                    "content": "{\"found\":true,\"x\":500,\"y\":250,\"reason\":\"save\"}"
                }
            }]
        })
        .to_string();

        let (base_url, captured, handle) =
            spawn_mock_server("HTTP/1.1 200 OK", payload, Duration::ZERO).await;
        let client = VlmClient::new(VlmClientConfig {
            provider: VlmProvider::OpenAiCompatible,
            base_url: format!("{base_url}/v1"),
            api_key: Some("sk-secret-456".to_string()),
            model: "gpt-4o-mini".to_string(),
            coord_mode: CoordMode::Normalized1000,
            timeout: Duration::from_secs(5),
        })
        .unwrap();

        let res = client
            .locate(&GroundingRequest {
                target: "Save",
                context: None,
                image_bytes: b"png-bytes",
                mime_type: "image/png",
                image_width: 1000,
                image_height: 1000,
            })
            .await
            .unwrap();
        handle.await.unwrap();

        let req = captured.lock().await.take().unwrap();
        assert_eq!(req.path, "/v1/chat/completions");
        assert_eq!(req.authorization.as_deref(), Some("Bearer sk-secret-456"));

        let sent: Value = serde_json::from_slice(&req.body).unwrap();
        assert!(sent.get("response_format").is_none());
        assert_eq!(sent["model"], "gpt-4o-mini");
        assert_eq!(
            sent["messages"][0]["content"][1]["image_url"]["url"],
            format!("data:image/png;base64,{}", BASE64_STANDARD.encode(b"png-bytes"))
        );

        assert!(res.found);
        assert_eq!(res.point, Some(GroundingPoint { x: 0.5, y: 0.25 }));
    }

    #[tokio::test]
    async fn openai_compatible_local_without_key_and_array_content() {
        let payload = json!({
            "choices": [{
                "message": {
                    "content": [
                        { "type": "text", "text": "Here is the element: " },
                        { "type": "text", "text": "{\"found\":true,\"x\":320,\"y\":180}" }
                    ]
                }
            }]
        })
        .to_string();

        let (base_url, captured, handle) =
            spawn_mock_server("HTTP/1.1 200 OK", payload, Duration::ZERO).await;
        let client = VlmClient::new(VlmClientConfig {
            provider: VlmProvider::OpenAiCompatible,
            base_url: format!("{base_url}/v1/chat/completions"),
            api_key: None,
            model: "qwen2.5-vl".to_string(),
            coord_mode: CoordMode::Pixels,
            timeout: Duration::from_secs(5),
        })
        .unwrap();

        let res = client
            .locate(&GroundingRequest {
                target: "Close icon",
                context: None,
                image_bytes: b"webp-bytes",
                mime_type: "image/webp",
                image_width: 640,
                image_height: 360,
            })
            .await
            .unwrap();
        handle.await.unwrap();

        let req = captured.lock().await.take().unwrap();
        assert_eq!(req.path, "/v1/chat/completions");
        assert!(req.authorization.is_none());
        assert!(res.found);
        assert_eq!(res.point, Some(GroundingPoint { x: 0.5, y: 0.5 }));
    }

    #[tokio::test]
    async fn non_2xx_error_and_timeout_do_not_leak_api_key() {
        let secret = "gem-super-secret-xyz";
        let (base_url, _captured, handle) = spawn_mock_server(
            "HTTP/1.1 500 Internal Server Error",
            format!("{{\"error\":\"failed with {secret}\"}}"),
            Duration::ZERO,
        )
        .await;
        let client = VlmClient::new(VlmClientConfig {
            provider: VlmProvider::Gemini,
            base_url,
            api_key: Some(secret.to_string()),
            model: "gemini-2.5-flash".to_string(),
            coord_mode: CoordMode::Normalized1000,
            timeout: Duration::from_secs(5),
        })
        .unwrap();

        let err = client
            .locate(&GroundingRequest {
                target: "Button",
                context: None,
                image_bytes: b"img",
                mime_type: "image/png",
                image_width: 100,
                image_height: 100,
            })
            .await
            .unwrap_err();
        handle.await.unwrap();

        let msg = err.to_string();
        assert!(msg.contains("500"));
        assert!(!msg.contains(secret));

        // Timeout test
        let (slow_url, _captured, slow_handle) = spawn_mock_server(
            "HTTP/1.1 200 OK",
            "{}".to_string(),
            Duration::from_millis(500),
        )
        .await;
        let fast_client = VlmClient::new(VlmClientConfig {
            provider: VlmProvider::OpenAiCompatible,
            base_url: slow_url,
            api_key: Some("sk-timeout-secret".to_string()),
            model: "slow-model".to_string(),
            coord_mode: CoordMode::Normalized1000,
            timeout: Duration::from_millis(80),
        })
        .unwrap();

        let timeout_err = fast_client
            .locate(&GroundingRequest {
                target: "Button",
                context: None,
                image_bytes: b"img",
                mime_type: "image/png",
                image_width: 100,
                image_height: 100,
            })
            .await
            .unwrap_err();
        let timeout_msg = format!("{timeout_err:#}");
        assert!(!timeout_msg.contains("sk-timeout-secret"));
        slow_handle.abort();
    }
}
