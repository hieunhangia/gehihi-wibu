use std::fmt;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async_with_config};

use crate::config::AppConfig;
use crate::gemini::protocol::{
    AUDIO_STREAM_END_JSON, FunctionDeclaration, FunctionResponsePayload, GeminiEvent, SetupOptions,
    ThinkingLevel, build_client_text_message, build_context_update_message,
    build_setup_message_with_options, build_tool_response_message, encode_realtime_audio_json,
    encode_realtime_video_base64_json, encode_realtime_video_json, parse_server_message,
};

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
pub const SETUP_TIMEOUT: Duration = Duration::from_secs(15);
pub const UPSTREAM_MAX_MESSAGE_SIZE: usize = 16 * 1024 * 1024;
pub const UPSTREAM_MAX_FRAME_SIZE: usize = 16 * 1024 * 1024;

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

#[derive(Clone)]
pub struct GeminiSessionConfig {
    pub ws_url: String,
    pub api_key: String,
    pub model: String,
    pub voice: String,
    pub language_code: Option<String>,
    pub system_instruction: String,
    pub tool_declarations: Vec<FunctionDeclaration>,
    pub thinking_level: Option<ThinkingLevel>,
    pub proactive_video: bool,
    pub enable_session_resumption: bool,
    pub session_resumption_handle: Option<String>,
}

impl fmt::Debug for GeminiSessionConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let tool_names: Vec<&str> = self
            .tool_declarations
            .iter()
            .map(|t| t.name.as_str())
            .collect();

        f.debug_struct("GeminiSessionConfig")
            .field("ws_url", &self.ws_url)
            .field("api_key", &"[REDACTED]")
            .field("model", &self.model)
            .field("voice", &self.voice)
            .field("language_code", &self.language_code)
            .field("system_instruction", &self.system_instruction)
            .field("tool_declarations", &tool_names)
            .field("thinking_level", &self.thinking_level)
            .field("proactive_video", &self.proactive_video)
            .field("enable_session_resumption", &self.enable_session_resumption)
            .field(
                "session_resumption_handle",
                &self
                    .session_resumption_handle
                    .as_deref()
                    .map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

impl From<&AppConfig> for GeminiSessionConfig {
    fn from(cfg: &AppConfig) -> Self {
        Self {
            ws_url: cfg.gemini_ws_url.clone(),
            api_key: cfg.gemini_api_key.clone(),
            model: cfg.gemini_model.clone(),
            voice: cfg.gemini_voice.clone(),
            language_code: cfg.gemini_language_code.clone(),
            system_instruction: String::new(),
            tool_declarations: Vec::new(),
            thinking_level: cfg.gemini_thinking_level,
            proactive_video: cfg.gemini_proactive_video,
            enable_session_resumption: cfg.gemini_session_resumption,
            session_resumption_handle: None,
        }
    }
}

pub struct GeminiSender {
    sink: SplitSink<WsStream, Message>,
}

impl GeminiSender {
    async fn send_json_text(&mut self, json_text: String) -> Result<()> {
        self.sink
            .send(Message::text(json_text))
            .await
            .context("failed to send WebSocket message to Gemini")
    }

    /// Stream a 16 kHz PCM audio chunk to Gemini Live.
    pub async fn send_audio_pcm(&mut self, pcm_bytes: &[u8]) -> Result<()> {
        let payload = encode_realtime_audio_json(pcm_bytes);
        self.send_json_text(payload).await
    }

    /// Stream a raw video frame (e.g., JPEG/PNG) to Gemini Live; empty inputs are a clean no-op.
    pub async fn send_video_frame(&mut self, mime_type: &str, image_bytes: &[u8]) -> Result<()> {
        if image_bytes.is_empty() || mime_type.trim().is_empty() {
            return Ok(());
        }
        let payload = encode_realtime_video_json(mime_type, image_bytes)?;
        self.send_json_text(payload).await
    }

    /// Stream a pre-encoded base64 video frame to Gemini Live; blank inputs are a clean no-op.
    pub async fn send_video_frame_base64(
        &mut self,
        mime_type: &str,
        base64_data: &str,
    ) -> Result<()> {
        if mime_type.trim().is_empty() || base64_data.trim().is_empty() {
            return Ok(());
        }
        let payload = encode_realtime_video_base64_json(mime_type, base64_data)?;
        self.send_json_text(payload).await
    }

    /// Signal the end of the user's current audio stream.
    pub async fn send_audio_stream_end(&mut self) -> Result<()> {
        self.send_json_text(AUDIO_STREAM_END_JSON.to_string()).await
    }

    /// Send a user text turn to Gemini Live.
    pub async fn send_text(&mut self, text: &str) -> Result<()> {
        let payload = serde_json::to_string(&build_client_text_message(text))
            .context("failed to serialize client text message")?;
        self.send_json_text(payload).await
    }

    /// Send one or more tool responses back to Gemini Live.
    pub async fn send_tool_response(
        &mut self,
        responses: &[FunctionResponsePayload],
    ) -> Result<()> {
        let payload = serde_json::to_string(&build_tool_response_message(responses))
            .context("failed to serialize tool response message")?;
        self.send_json_text(payload).await
    }

    /// Send a mid-session `contextUpdate`; no-ops cleanly if both instruction is blank and tools is `None`.
    pub async fn send_context_update(
        &mut self,
        system_instruction: Option<&str>,
        tools: Option<&[FunctionDeclaration]>,
    ) -> Result<()> {
        let has_instruction = system_instruction
            .map(str::trim)
            .is_some_and(|s| !s.is_empty());
        if !has_instruction && tools.is_none() {
            return Ok(());
        }
        let payload = serde_json::to_string(&build_context_update_message(system_instruction, tools))
            .context("failed to serialize contextUpdate message")?;
        self.send_json_text(payload).await
    }

    /// Gracefully close the WebSocket sink.
    pub async fn close(&mut self) -> Result<()> {
        self.sink
            .close()
            .await
            .context("failed to close Gemini WebSocket")
    }
}

pub struct GeminiReceiver {
    stream: SplitStream<WsStream>,
    buffered_events: Vec<GeminiEvent>,
}

impl GeminiReceiver {
    /// Receive the next non-empty batch of `GeminiEvent`s, or `Ok(None)` when closed.
    pub async fn next_events(&mut self) -> Result<Option<Vec<GeminiEvent>>> {
        if !self.buffered_events.is_empty() {
            return Ok(Some(std::mem::take(&mut self.buffered_events)));
        }

        while let Some(frame_res) = self.stream.next().await {
            let frame = frame_res.context("Gemini WebSocket read error")?;
            let raw = match frame {
                Message::Text(text) => text.as_bytes().to_vec(),
                Message::Binary(bytes) => bytes.to_vec(),
                Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => continue,
                Message::Close(_) => return Ok(None),
            };

            let events = parse_server_message(&raw)?;
            if !events.is_empty() {
                return Ok(Some(events));
            }
        }

        Ok(None)
    }
}

/// Connect to Gemini Live, send the `setup` payload, and wait for `setupComplete`.
pub async fn connect_session(cfg: &GeminiSessionConfig) -> Result<(GeminiSender, GeminiReceiver)> {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    let mut request = cfg
        .ws_url
        .as_str()
        .into_client_request()
        .context("invalid Gemini WebSocket URL")?;

    let api_key_header = HeaderValue::from_str(&cfg.api_key)
        .map_err(|_| anyhow::anyhow!("invalid x-goog-api-key header value"))?;
    request
        .headers_mut()
        .insert("x-goog-api-key", api_key_header);

    let ws_config = WebSocketConfig::default()
        .max_message_size(Some(UPSTREAM_MAX_MESSAGE_SIZE))
        .max_frame_size(Some(UPSTREAM_MAX_FRAME_SIZE));

    let (ws_stream, _) = tokio::time::timeout(
        CONNECT_TIMEOUT,
        connect_async_with_config(request, Some(ws_config), true),
    )
    .await
    .context("timed out connecting to Gemini WebSocket")?
    .context("failed to connect to Gemini WebSocket")?;

    let (mut sink, mut stream) = ws_stream.split();

    let setup_msg = build_setup_message_with_options(&SetupOptions {
        model: &cfg.model,
        voice: &cfg.voice,
        language_code: cfg.language_code.as_deref(),
        system_instruction: &cfg.system_instruction,
        tools: &cfg.tool_declarations,
        thinking_level: cfg.thinking_level,
        proactive_video: cfg.proactive_video,
        enable_session_resumption: cfg.enable_session_resumption,
        session_resumption_handle: cfg.session_resumption_handle.as_deref(),
    });
    let setup_json =
        serde_json::to_string(&setup_msg).context("failed to serialize Gemini setup message")?;

    tokio::time::timeout(CONNECT_TIMEOUT, sink.send(Message::text(setup_json)))
        .await
        .context("timed out sending Gemini setup message")?
        .context("failed to send Gemini setup message")?;

    let buffered_events = tokio::time::timeout(SETUP_TIMEOUT, async {
        let mut buffered = Vec::new();
        while let Some(frame_res) = stream.next().await {
            let frame = frame_res.context("Gemini WebSocket error while waiting for setupComplete")?;
            let raw = match frame {
                Message::Text(text) => text.as_bytes().to_vec(),
                Message::Binary(bytes) => bytes.to_vec(),
                Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => continue,
                Message::Close(Some(close_frame)) => {
                    bail!(
                        "Gemini WebSocket closed before setupComplete (code {}: {})",
                        close_frame.code,
                        close_frame.reason
                    );
                }
                Message::Close(None) => {
                    bail!("Gemini WebSocket closed before setupComplete");
                }
            };

            let events = parse_server_message(&raw)?;
            let mut saw_setup = false;
            for event in events {
                if matches!(event, GeminiEvent::SetupComplete) {
                    saw_setup = true;
                } else {
                    buffered.push(event);
                }
            }
            if saw_setup {
                return Ok(buffered);
            }
        }
        bail!("Gemini WebSocket stream ended before setupComplete")
    })
    .await
    .context("timed out waiting for Gemini setupComplete")??;

    Ok((
        GeminiSender { sink },
        GeminiReceiver {
            stream,
            buffered_events,
        },
    ))
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use futures_util::{SinkExt, StreamExt};
    use serde_json::{Value, json};
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_hdr_async;
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
    use tokio_tungstenite::tungstenite::protocol::CloseFrame;
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

    use super::*;
    use crate::gemini::protocol::{
        FunctionBehavior, FunctionCall, FunctionResponseScheduling,
    };

    fn test_session_config(ws_url: String) -> GeminiSessionConfig {
        GeminiSessionConfig {
            ws_url,
            api_key: "secret-gemini-api-key".to_string(),
            model: "gemini-4-live".to_string(),
            voice: "Aoede".to_string(),
            language_code: Some("en-US".to_string()),
            system_instruction: "Assist the user".to_string(),
            tool_declarations: vec![FunctionDeclaration {
                name: "get_time".to_string(),
                description: "Get current time".to_string(),
                parameters: json!({ "type": "object" }),
                behavior: Some(FunctionBehavior::Blocking),
            }],
            thinking_level: Some(ThinkingLevel::Low),
            proactive_video: true,
            enable_session_resumption: true,
            session_resumption_handle: Some("secret-resume-handle".to_string()),
        }
    }

    #[test]
    fn debug_redacts_secrets_and_from_app_config() {
        let app_cfg = AppConfig::from_lookup(|k| match k {
            "GEMINI_API_KEY" => Some("my-secret-api-key".to_string()),
            "GEMINI_MODEL" => Some("gemini-4-live".to_string()),
            "GEMINI_VOICE" => Some("Aoede".to_string()),
            "GEMINI_LANGUAGE_CODE" => Some("vi-VN".to_string()),
            "GEMINI_THINKING_LEVEL" => Some("high".to_string()),
            "GEMINI_PROACTIVE_VIDEO" => Some("false".to_string()),
            "GEMINI_SESSION_RESUMPTION" => Some("true".to_string()),
            _ => None,
        })
        .unwrap();

        let mut session_cfg = GeminiSessionConfig::from(&app_cfg);
        session_cfg.session_resumption_handle = Some("secret-handle-value".to_string());
        session_cfg.tool_declarations.push(FunctionDeclaration {
            name: "search_web".to_string(),
            description: "desc".to_string(),
            parameters: json!({}),
            behavior: None,
        });

        assert_eq!(session_cfg.ws_url, app_cfg.gemini_ws_url);
        assert_eq!(session_cfg.api_key, "my-secret-api-key");
        assert_eq!(session_cfg.language_code.as_deref(), Some("vi-VN"));
        assert_eq!(session_cfg.thinking_level, Some(ThinkingLevel::High));
        assert!(!session_cfg.proactive_video);
        assert!(session_cfg.enable_session_resumption);

        let dbg = format!("{session_cfg:?}");
        assert!(!dbg.contains("my-secret-api-key"));
        assert!(!dbg.contains("secret-handle-value"));
        assert!(dbg.contains("[REDACTED]"));
        assert!(dbg.contains("search_web"));
    }

    #[tokio::test]
    async fn end_to_end_mock_ws_session() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut captured_key = None;
            let ws_stream = accept_hdr_async(stream, |req: &Request, resp: Response| {
                captured_key = req
                    .headers()
                    .get("x-goog-api-key")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                Ok(resp)
            })
            .await
            .unwrap();
            assert_eq!(captured_key.as_deref(), Some("secret-gemini-api-key"));

            let (mut write, mut read) = ws_stream.split();

            // 1. Verify setup payload
            let setup_frame = read.next().await.unwrap().unwrap();
            let setup_val: Value = serde_json::from_str(setup_frame.to_text().unwrap()).unwrap();
            assert_eq!(setup_val["setup"]["model"], "models/gemini-4-live");
            assert_eq!(
                setup_val["setup"]["generationConfig"]["thinkingConfig"]["thinkingLevel"],
                "LOW"
            );
            assert_eq!(
                setup_val["setup"]["sessionResumption"]["handle"],
                "secret-resume-handle"
            );

            // 2. Send binary setupComplete bundled with SessionResumptionUpdate
            let bundled = serde_json::to_vec(&json!({
                "setupComplete": {},
                "sessionResumptionUpdate": {
                    "newHandle": "new-handle-2",
                    "resumable": true
                }
            }))
            .unwrap();
            write.send(Message::binary(bundled)).await.unwrap();

            // 3. Read audio, video, text, contextUpdate, audioStreamEnd
            let audio_msg: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(
                audio_msg["realtimeInput"]["audio"]["mimeType"],
                "audio/pcm;rate=16000"
            );

            let video_msg: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(video_msg["realtimeInput"]["video"]["mimeType"], "image/jpeg");

            let text_msg: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(
                text_msg["clientContent"]["turns"][0]["parts"][0]["text"],
                "hello"
            );

            let ctx_msg: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(
                ctx_msg["contextUpdate"]["systemInstruction"]["parts"][0]["text"],
                "Updated instruction"
            );
            assert_eq!(ctx_msg["contextUpdate"]["tools"], json!([]));

            let end_msg: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(end_msg["realtimeInput"]["audioStreamEnd"], true);

            // 4. Send toolCall, expect toolResponse, then send audio + turnComplete
            write
                .send(Message::text(
                    json!({
                        "toolCall": {
                            "functionCalls": [{
                                "id": "call-42",
                                "name": "get_time",
                                "args": {}
                            }]
                        }
                    })
                    .to_string(),
                ))
                .await
                .unwrap();

            let tool_resp: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(
                tool_resp["toolResponse"]["functionResponses"][0]["id"],
                "call-42"
            );
            assert_eq!(
                tool_resp["toolResponse"]["functionResponses"][0]["scheduling"],
                "SILENT"
            );

            write
                .send(Message::text(
                    json!({
                        "serverContent": {
                            "modelTurn": {
                                "parts": [{
                                    "inlineData": {
                                        "mimeType": "audio/pcm;rate=24000",
                                        "data": STANDARD.encode(b"\x0a\x0b")
                                    }
                                }]
                            },
                            "turnComplete": true
                        }
                    })
                    .to_string(),
                ))
                .await
                .unwrap();

            write.send(Message::Close(None)).await.unwrap();
        });

        let cfg = test_session_config(format!("ws://{addr}"));
        let (mut sender, mut receiver) = connect_session(&cfg).await.unwrap();

        // Bundled SessionResumptionUpdate preserved from setupComplete frame
        let first_events = receiver.next_events().await.unwrap().unwrap();
        assert_eq!(
            first_events,
            vec![GeminiEvent::SessionResumptionUpdate {
                new_handle: Some("new-handle-2".to_string()),
                resumable: true,
            }]
        );

        // Empty video / blank contextUpdate are clean no-ops
        sender.send_video_frame("image/jpeg", b"").await.unwrap();
        sender.send_video_frame("   ", b"abc").await.unwrap();
        sender.send_video_frame_base64("image/jpeg", "  ").await.unwrap();
        sender.send_context_update(Some("   "), None).await.unwrap();

        sender.send_audio_pcm(b"\x01\x02").await.unwrap();
        sender.send_video_frame("image/jpeg", b"img").await.unwrap();
        sender.send_text("hello").await.unwrap();
        sender
            .send_context_update(Some("Updated instruction"), Some(&[]))
            .await
            .unwrap();
        sender.send_audio_stream_end().await.unwrap();

        let tool_events = receiver.next_events().await.unwrap().unwrap();
        assert_eq!(
            tool_events,
            vec![GeminiEvent::ToolCall {
                function_calls: vec![FunctionCall {
                    id: Some("call-42".to_string()),
                    name: "get_time".to_string(),
                    args: json!({}),
                }]
            }]
        );

        sender
            .send_tool_response(&[FunctionResponsePayload {
                id: Some("call-42".to_string()),
                name: "get_time".to_string(),
                response: json!({ "time": "12:00" }),
                scheduling: Some(FunctionResponseScheduling::Silent),
            }])
            .await
            .unwrap();

        let audio_events = receiver.next_events().await.unwrap().unwrap();
        assert_eq!(
            audio_events,
            vec![
                GeminiEvent::AudioChunk {
                    mime_type: "audio/pcm;rate=24000".to_string(),
                    pcm_data: vec![0x0a, 0x0b],
                },
                GeminiEvent::TurnComplete,
            ]
        );

        assert_eq!(receiver.next_events().await.unwrap(), None);
        sender.close().await.unwrap();
        server_task.await.unwrap();
    }

    #[tokio::test]
    async fn early_close_reports_reason_without_leaking_api_key() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let ws_stream = tokio_tungstenite::accept_async(stream).await.unwrap();
            let (mut write, mut read) = ws_stream.split();
            let setup_frame = read.next().await.unwrap().unwrap();
            let setup_val: Value = serde_json::from_str(setup_frame.to_text().unwrap()).unwrap();
            assert!(setup_val["setup"].get("tools").is_none());

            write
                .send(Message::Close(Some(CloseFrame {
                    code: CloseCode::Policy,
                    reason: "invalid model".into(),
                })))
                .await
                .unwrap();
        });

        let mut cfg = test_session_config(format!("ws://{addr}"));
        cfg.tool_declarations.clear();

        let err = match connect_session(&cfg).await {
            Ok(_) => panic!("expected early close error"),
            Err(err) => err,
        };
        let msg = err.to_string();
        assert!(msg.contains("invalid model"));
        assert!(!msg.contains(&cfg.api_key));

        server_task.await.unwrap();
    }
}
