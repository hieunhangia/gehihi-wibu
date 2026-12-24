use anyhow::{Context, Result};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub const AUDIO_STREAM_END_JSON: &str = r#"{"realtimeInput":{"audioStreamEnd":true}}"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ThinkingLevel {
    Minimal,
    Low,
    Medium,
    High,
}

impl ThinkingLevel {
    /// Return whether this level enables background thinking (`Low`, `Medium`, or `High`).
    pub fn is_background_thinking(self) -> bool {
        matches!(self, Self::Low | Self::Medium | Self::High)
    }

    /// Parse a thinking level from a trimmed, case-insensitive string.
    pub fn parse_level(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "minimal" => Some(Self::Minimal),
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FunctionResponseScheduling {
    Silent,
    WhenIdle,
    Interrupt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum InteractionStatus {
    InProgress,
    Idle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FunctionBehavior {
    Blocking,
    NonBlocking,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MediaResolution {
    #[serde(rename = "MEDIA_RESOLUTION_LOW")]
    Low,
    #[serde(rename = "MEDIA_RESOLUTION_MEDIUM")]
    Medium,
    #[serde(rename = "MEDIA_RESOLUTION_HIGH")]
    High,
}

impl MediaResolution {
    /// Parse a media resolution from a trimmed, case-insensitive string (`low`, `medium`, or `high`).
    pub fn parse_resolution(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            _ => None,
        }
    }

    /// Parse a media resolution setting: `"auto"` -> `Some(None)`, valid resolution -> `Some(Some(res))`, invalid -> `None`.
    pub fn parse_setting(raw: &str) -> Option<Option<Self>> {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("auto") {
            Some(None)
        } else {
            Self::parse_resolution(trimmed).map(Some)
        }
    }
}

/// Pure function declaration schema shared across tool crates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FunctionDeclaration {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

/// Session-scoped function declaration paired with its resolved Gemini Live execution behavior.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SessionFunctionDeclaration {
    #[serde(flatten)]
    pub declaration: FunctionDeclaration,
    pub behavior: FunctionBehavior,
}

impl Serialize for SessionFunctionDeclaration {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut s = serializer.serialize_struct("SessionFunctionDeclaration", 4)?;
        s.serialize_field("name", &self.declaration.name)?;
        s.serialize_field("description", &self.declaration.description)?;
        s.serialize_field("parameters", &self.declaration.parameters)?;
        s.serialize_field("behavior", &self.behavior)?;
        s.end()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionCall {
    pub id: Option<String>,
    pub name: String,
    pub args: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionResponsePayload {
    pub id: Option<String>,
    pub name: String,
    pub response: Value,
    pub scheduling: Option<FunctionResponseScheduling>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GeminiEvent {
    SetupComplete,
    AudioChunk {
        mime_type: String,
        pcm_data: Vec<u8>,
    },
    InputTranscript {
        text: String,
    },
    OutputTranscript {
        text: String,
    },
    TextDelta {
        text: String,
    },
    ToolCall {
        function_calls: Vec<FunctionCall>,
    },
    ToolCallCancellation {
        ids: Vec<String>,
    },
    InteractionStatus {
        status: InteractionStatus,
    },
    SessionResumptionUpdate {
        new_handle: Option<String>,
        resumable: bool,
    },
    Interrupted,
    TurnComplete,
    GoAway {
        time_left: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub struct SetupOptions<'a> {
    pub model: &'a str,
    pub voice: &'a str,
    pub language_code: Option<&'a str>,
    pub system_instruction: &'a str,
    pub tools: &'a [SessionFunctionDeclaration],
    pub thinking_level: Option<ThinkingLevel>,
    pub media_resolution: Option<MediaResolution>,
    pub proactive_video: bool,
    pub enable_session_resumption: bool,
    pub session_resumption_handle: Option<&'a str>,
}

/// Normalize a Gemini model name by prepending `"models/"` if missing.
pub fn normalize_model_name(model: &str) -> String {
    let trimmed = model.trim();
    if trimmed.starts_with("models/") {
        trimmed.to_string()
    } else {
        format!("models/{trimmed}")
    }
}

/// Build the initial `setup` payload using full Gemini 4 Live options.
pub fn build_setup_message_with_options(opts: &SetupOptions<'_>) -> Value {
    let voice = opts.voice.trim();
    let voice_config = if voice.starts_with("voice_") || voice.starts_with("voicekey_") {
        json!({ "voice": voice })
    } else {
        json!({ "prebuiltVoiceConfig": { "voiceName": voice } })
    };

    let mut speech_config = Map::new();
    speech_config.insert("voiceConfig".to_string(), voice_config);
    if let Some(lang) = opts
        .language_code
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        speech_config.insert("languageCode".to_string(), json!(lang));
    }

    let mut generation_config = Map::new();
    generation_config.insert("responseModalities".to_string(), json!(["AUDIO"]));
    generation_config.insert("speechConfig".to_string(), Value::Object(speech_config));
    if let Some(level) = opts.thinking_level {
        generation_config.insert(
            "thinkingConfig".to_string(),
            json!({ "thinkingLevel": level }),
        );
    }
    if let Some(resolution) = opts.media_resolution {
        generation_config.insert("mediaResolution".to_string(), json!(resolution));
    }

    let mut setup = Map::new();
    setup.insert("model".to_string(), json!(normalize_model_name(opts.model)));
    setup.insert(
        "generationConfig".to_string(),
        Value::Object(generation_config),
    );

    if !opts.system_instruction.trim().is_empty() {
        setup.insert(
            "systemInstruction".to_string(),
            json!({ "parts": [{ "text": opts.system_instruction }] }),
        );
    }

    if !opts.tools.is_empty() {
        setup.insert(
            "tools".to_string(),
            json!([{ "functionDeclarations": opts.tools }]),
        );
    }

    setup.insert("inputAudioTranscription".to_string(), json!({}));
    setup.insert("outputAudioTranscription".to_string(), json!({}));
    setup.insert(
        "contextWindowCompression".to_string(),
        json!({ "slidingWindow": {} }),
    );

    setup.insert(
        "realtimeInputConfig".to_string(),
        json!({ "turnCoverage": "TURN_INCLUDES_AUDIO_ACTIVITY_AND_ALL_VIDEO" }),
    );

    if opts.proactive_video {
        setup.insert(
            "proactivity".to_string(),
            json!({ "proactiveVideo": true }),
        );
    }

    if let Some(handle) = opts
        .session_resumption_handle
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        setup.insert(
            "sessionResumption".to_string(),
            json!({ "handle": handle }),
        );
    } else if opts.enable_session_resumption {
        setup.insert("sessionResumption".to_string(), json!({}));
    }

    json!({ "setup": Value::Object(setup) })
}

/// Build a `contextUpdate` payload to update system instruction and/or tool declarations mid-session.
pub fn build_context_update_message(
    system_instruction: Option<&str>,
    tools: Option<&[SessionFunctionDeclaration]>,
) -> Value {
    let mut ctx = Map::new();

    if let Some(instruction) = system_instruction.filter(|s| !s.trim().is_empty()) {
        ctx.insert(
            "systemInstruction".to_string(),
            json!({ "parts": [{ "text": instruction }] }),
        );
    }

    if let Some(decls) = tools {
        if decls.is_empty() {
            ctx.insert("tools".to_string(), json!([]));
        } else {
            ctx.insert(
                "tools".to_string(),
                json!([{ "functionDeclarations": decls }]),
            );
        }
    }

    json!({ "contextUpdate": Value::Object(ctx) })
}

/// Pre-allocate and directly encode a `realtimeInput.audio` JSON string.
pub fn encode_realtime_audio_json(pcm_bytes: &[u8]) -> String {
    let b64_len = pcm_bytes.len().div_ceil(3) * 4;
    let prefix = r#"{"realtimeInput":{"audio":{"mimeType":"audio/pcm;rate=16000","data":""#;
    let suffix = r#""}}}"#;
    let mut out = String::with_capacity(prefix.len() + b64_len + suffix.len());
    out.push_str(prefix);
    STANDARD.encode_string(pcm_bytes, &mut out);
    out.push_str(suffix);
    out
}

fn push_json_str(out: &mut String, s: &str) -> Result<()> {
    if s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'+' | b'.' | b';' | b'=' | b' '))
    {
        out.push('"');
        out.push_str(s);
        out.push('"');
    } else {
        let escaped = serde_json::to_string(s).context("failed to JSON-escape string")?;
        out.push_str(&escaped);
    }
    Ok(())
}

/// Directly encode a `realtimeInput.video` JSON string from raw image bytes.
pub fn encode_realtime_video_json(mime_type: &str, image_bytes: &[u8]) -> Result<String> {
    let b64_len = image_bytes.len().div_ceil(3) * 4;
    let prefix = r#"{"realtimeInput":{"video":{"mimeType":"#;
    let mid = r#","data":""#;
    let suffix = r#""}}}"#;
    let mut out =
        String::with_capacity(prefix.len() + mime_type.len() + 2 + mid.len() + b64_len + suffix.len());
    out.push_str(prefix);
    push_json_str(&mut out, mime_type)?;
    out.push_str(mid);
    STANDARD.encode_string(image_bytes, &mut out);
    out.push_str(suffix);
    Ok(out)
}

/// Build a `realtimeInput.text` message from the user.
pub fn build_realtime_text_message(text: &str) -> Value {
    json!({
        "realtimeInput": {
            "text": text
        }
    })
}

/// Build a `toolResponse` message from one or more function responses.
pub fn build_tool_response_message(responses: &[FunctionResponsePayload]) -> Value {
    let formatted: Vec<Value> = responses
        .iter()
        .map(|r| {
            let mut obj = Map::new();
            if let Some(id) = r.id.as_deref().filter(|s| !s.is_empty()) {
                obj.insert("id".to_string(), json!(id));
            }
            obj.insert("name".to_string(), json!(r.name));
            obj.insert("response".to_string(), r.response.clone());
            if let Some(scheduling) = r.scheduling {
                obj.insert("scheduling".to_string(), json!(scheduling));
            }
            Value::Object(obj)
        })
        .collect();

    json!({
        "toolResponse": {
            "functionResponses": formatted
        }
    })
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawServerMessage {
    setup_complete: Option<Value>,
    server_content: Option<RawServerContent>,
    tool_call: Option<RawToolCall>,
    tool_call_cancellation: Option<RawToolCallCancellation>,
    go_away: Option<RawGoAway>,
    session_resumption_update: Option<RawSessionResumptionUpdate>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawServerContent {
    interrupted: Option<bool>,
    model_turn: Option<RawModelTurn>,
    input_transcription: Option<RawTranscription>,
    output_transcription: Option<RawTranscription>,
    turn_complete: Option<bool>,
    interaction_status: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawModelTurn {
    #[serde(default)]
    parts: Vec<RawPart>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPart {
    thought: Option<bool>,
    text: Option<String>,
    inline_data: Option<RawInlineData>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawInlineData {
    mime_type: Option<String>,
    data: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawTranscription {
    text: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawToolCall {
    #[serde(default)]
    function_calls: Vec<RawFunctionCall>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawFunctionCall {
    id: Option<String>,
    name: String,
    args: Option<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawToolCallCancellation {
    #[serde(default)]
    ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawGoAway {
    time_left: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSessionResumptionUpdate {
    new_handle: Option<String>,
    resumable: Option<bool>,
}

/// Parse a raw JSON server message from Gemini Live into ordered `GeminiEvent`s.
pub fn parse_server_message(raw_json: &[u8]) -> Result<Vec<GeminiEvent>> {
    let msg: RawServerMessage =
        serde_json::from_slice(raw_json).context("failed to parse Gemini server JSON message")?;

    let mut events = Vec::new();

    if msg.setup_complete.is_some() {
        events.push(GeminiEvent::SetupComplete);
    }

    if let Some(sc) = msg.server_content {
        if sc.interrupted == Some(true) {
            events.push(GeminiEvent::Interrupted);
        }

        if let Some(model_turn) = sc.model_turn {
            for part in model_turn.parts {
                if part.thought == Some(true) {
                    continue;
                }

                if let Some(inline) = part.inline_data
                    && let (Some(mime_type), Some(data)) = (inline.mime_type, inline.data)
                    && mime_type.starts_with("audio/")
                {
                    let pcm_data = STANDARD
                        .decode(data.as_bytes())
                        .context("failed to decode base64 audio chunk")?;
                    events.push(GeminiEvent::AudioChunk {
                        mime_type,
                        pcm_data,
                    });
                }

                if let Some(text) = part.text
                    && !text.is_empty()
                {
                    events.push(GeminiEvent::TextDelta { text });
                }
            }
        }

        if let Some(input_tr) = sc.input_transcription
            && let Some(text) = input_tr.text
            && !text.is_empty()
        {
            events.push(GeminiEvent::InputTranscript { text });
        }

        if let Some(output_tr) = sc.output_transcription
            && let Some(text) = output_tr.text
            && !text.is_empty()
        {
            events.push(GeminiEvent::OutputTranscript { text });
        }

        if sc.turn_complete == Some(true) {
            events.push(GeminiEvent::TurnComplete);
        }

        if let Some(status_raw) = sc.interaction_status {
            match status_raw.as_str() {
                "IN_PROGRESS" => events.push(GeminiEvent::InteractionStatus {
                    status: InteractionStatus::InProgress,
                }),
                "IDLE" => events.push(GeminiEvent::InteractionStatus {
                    status: InteractionStatus::Idle,
                }),
                _ => {}
            }
        }
    }

    if let Some(tool_call) = msg.tool_call {
        let function_calls: Vec<FunctionCall> = tool_call
            .function_calls
            .into_iter()
            .map(|fc| FunctionCall {
                id: fc.id.filter(|id| !id.is_empty()),
                name: fc.name,
                args: fc.args.unwrap_or_else(|| json!({})),
            })
            .collect();
        if !function_calls.is_empty() {
            events.push(GeminiEvent::ToolCall { function_calls });
        }
    }

    if let Some(cancellation) = msg.tool_call_cancellation {
        let ids: Vec<String> = cancellation
            .ids
            .into_iter()
            .filter(|id| !id.is_empty())
            .collect();
        if !ids.is_empty() {
            events.push(GeminiEvent::ToolCallCancellation { ids });
        }
    }

    if let Some(go_away) = msg.go_away {
        events.push(GeminiEvent::GoAway {
            time_left: go_away.time_left,
        });
    }

    if let Some(resumption) = msg.session_resumption_update {
        events.push(GeminiEvent::SessionResumptionUpdate {
            new_handle: resumption.new_handle.filter(|h| !h.is_empty()),
            resumable: resumption.resumable.unwrap_or(false),
        });
    }

    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_tool(behavior: FunctionBehavior) -> SessionFunctionDeclaration {
        SessionFunctionDeclaration {
            declaration: FunctionDeclaration {
                name: "search_web".to_string(),
                description: "Search the web".to_string(),
                parameters: json!({
                    "type": "object",
                    "properties": { "query": { "type": "string" } },
                    "required": ["query"]
                }),
            },
            behavior,
        }
    }

    #[test]
    fn normalize_model_name_adds_prefix_once() {
        assert_eq!(normalize_model_name("gemini-4-live"), "models/gemini-4-live");
        assert_eq!(
            normalize_model_name("models/gemini-4-live"),
            "models/gemini-4-live"
        );
        assert_eq!(
            normalize_model_name("  gemini-4-live  "),
            "models/gemini-4-live"
        );
    }

    #[test]
    fn thinking_level_helpers() {
        assert_eq!(ThinkingLevel::parse_level("minimal"), Some(ThinkingLevel::Minimal));
        assert_eq!(ThinkingLevel::parse_level(" LOW "), Some(ThinkingLevel::Low));
        assert_eq!(ThinkingLevel::parse_level("Medium"), Some(ThinkingLevel::Medium));
        assert_eq!(ThinkingLevel::parse_level("HIGH"), Some(ThinkingLevel::High));
        assert_eq!(ThinkingLevel::parse_level("unknown"), None);

        assert!(!ThinkingLevel::Minimal.is_background_thinking());
        assert!(ThinkingLevel::Low.is_background_thinking());
        assert!(ThinkingLevel::Medium.is_background_thinking());
        assert!(ThinkingLevel::High.is_background_thinking());
    }

    #[test]
    fn function_behavior_and_media_resolution_serde_and_parse() {
        assert_eq!(
            serde_json::to_value(FunctionBehavior::Blocking).unwrap(),
            json!("BLOCKING")
        );
        assert_eq!(
            serde_json::to_value(FunctionBehavior::NonBlocking).unwrap(),
            json!("NON_BLOCKING")
        );

        assert_eq!(
            MediaResolution::parse_resolution("low"),
            Some(MediaResolution::Low)
        );
        assert_eq!(
            MediaResolution::parse_resolution(" Medium "),
            Some(MediaResolution::Medium)
        );
        assert_eq!(
            MediaResolution::parse_resolution("HIGH"),
            Some(MediaResolution::High)
        );
        assert_eq!(MediaResolution::parse_resolution("ultra"), None);

        assert_eq!(MediaResolution::parse_setting("auto"), Some(None));
        assert_eq!(MediaResolution::parse_setting(" Auto "), Some(None));
        assert_eq!(
            MediaResolution::parse_setting("LOW"),
            Some(Some(MediaResolution::Low))
        );
        assert_eq!(
            MediaResolution::parse_setting("medium"),
            Some(Some(MediaResolution::Medium))
        );
        assert_eq!(
            MediaResolution::parse_setting("high"),
            Some(Some(MediaResolution::High))
        );
        assert_eq!(MediaResolution::parse_setting(""), None);
        assert_eq!(MediaResolution::parse_setting("4k"), None);

        assert_eq!(
            serde_json::to_value(MediaResolution::Low).unwrap(),
            json!("MEDIA_RESOLUTION_LOW")
        );
        assert_eq!(
            serde_json::to_value(MediaResolution::Medium).unwrap(),
            json!("MEDIA_RESOLUTION_MEDIUM")
        );
        assert_eq!(
            serde_json::to_value(MediaResolution::High).unwrap(),
            json!("MEDIA_RESOLUTION_HIGH")
        );

        let pure_decl = sample_tool(FunctionBehavior::Blocking).declaration;
        let pure_json = serde_json::to_value(&pure_decl).unwrap();
        assert!(pure_json.get("behavior").is_none());

        let blocking_json =
            serde_json::to_value(sample_tool(FunctionBehavior::Blocking)).unwrap();
        assert_eq!(blocking_json["behavior"], "BLOCKING");
        assert_eq!(blocking_json["name"], "search_web");
    }

    #[test]
    fn build_realtime_text_message_format() {
        assert_eq!(
            build_realtime_text_message("hello"),
            json!({ "realtimeInput": { "text": "hello" } })
        );
    }

    #[test]
    fn build_setup_message_defaults_and_options() {
        let tools = [sample_tool(FunctionBehavior::Blocking)];
        let basic = build_setup_message_with_options(&SetupOptions {
            model: "gemini-4-live",
            voice: "Aoede",
            language_code: None,
            system_instruction: "Be helpful",
            tools: &tools,
            thinking_level: None,
            media_resolution: None,
            proactive_video: false,
            enable_session_resumption: false,
            session_resumption_handle: None,
        });
        assert_eq!(basic["setup"]["model"], "models/gemini-4-live");
        assert_eq!(
            basic["setup"]["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]
                ["voiceName"],
            "Aoede"
        );
        assert!(basic["setup"]["generationConfig"].get("mediaResolution").is_none());
        assert!(basic["setup"].get("proactivity").is_none());
        assert_eq!(
            basic["setup"]["realtimeInputConfig"]["turnCoverage"],
            "TURN_INCLUDES_AUDIO_ACTIVITY_AND_ALL_VIDEO"
        );
        assert!(basic["setup"].get("sessionResumption").is_none());
        assert!(basic["setup"]["inputAudioTranscription"].is_object());
        assert!(basic["setup"]["outputAudioTranscription"].is_object());
        assert!(basic["setup"]["contextWindowCompression"]["slidingWindow"].is_object());
        assert_eq!(
            basic["setup"]["tools"][0]["functionDeclarations"][0]["behavior"],
            "BLOCKING"
        );

        let custom = build_setup_message_with_options(&SetupOptions {
            model: "models/gemini-4-live",
            voice: "voicekey_abc123",
            language_code: Some("vi-VN"),
            system_instruction: "   ",
            tools: &[],
            thinking_level: Some(ThinkingLevel::High),
            media_resolution: Some(MediaResolution::Medium),
            proactive_video: true,
            enable_session_resumption: true,
            session_resumption_handle: Some("resume-handle-1"),
        });

        assert_eq!(
            custom["setup"]["generationConfig"]["speechConfig"]["voiceConfig"]["voice"],
            "voicekey_abc123"
        );
        assert_eq!(
            custom["setup"]["generationConfig"]["speechConfig"]["languageCode"],
            "vi-VN"
        );
        assert_eq!(
            custom["setup"]["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "HIGH"
        );
        assert_eq!(
            custom["setup"]["generationConfig"]["mediaResolution"],
            "MEDIA_RESOLUTION_MEDIUM"
        );
        assert!(custom["setup"].get("systemInstruction").is_none());
        assert!(custom["setup"].get("tools").is_none());
        assert_eq!(custom["setup"]["proactivity"]["proactiveVideo"], true);
        assert_eq!(
            custom["setup"]["realtimeInputConfig"]["turnCoverage"],
            "TURN_INCLUDES_AUDIO_ACTIVITY_AND_ALL_VIDEO"
        );
        assert_eq!(
            custom["setup"]["sessionResumption"]["handle"],
            "resume-handle-1"
        );

        let voice_prefix = build_setup_message_with_options(&SetupOptions {
            model: "gemini-4-live",
            voice: "voice_custom",
            language_code: None,
            system_instruction: "Sys",
            tools: &[],
            thinking_level: None,
            media_resolution: Some(MediaResolution::High),
            proactive_video: false,
            enable_session_resumption: true,
            session_resumption_handle: Some("   "),
        });
        assert_eq!(
            voice_prefix["setup"]["generationConfig"]["speechConfig"]["voiceConfig"]["voice"],
            "voice_custom"
        );
        assert_eq!(
            voice_prefix["setup"]["generationConfig"]["mediaResolution"],
            "MEDIA_RESOLUTION_HIGH"
        );
        assert_eq!(voice_prefix["setup"]["sessionResumption"], json!({}));
    }

    #[test]
    fn build_context_update_message_variants() {
        let msg = build_context_update_message(
            Some("New prompt"),
            Some(&[sample_tool(FunctionBehavior::NonBlocking)]),
        );
        assert_eq!(
            msg["contextUpdate"]["systemInstruction"]["parts"][0]["text"],
            "New prompt"
        );
        assert_eq!(
            msg["contextUpdate"]["tools"][0]["functionDeclarations"][0]["name"],
            "search_web"
        );
        assert_eq!(
            msg["contextUpdate"]["tools"][0]["functionDeclarations"][0]["behavior"],
            "NON_BLOCKING"
        );

        let clear_tools = build_context_update_message(Some("   "), Some(&[]));
        assert!(clear_tools["contextUpdate"].get("systemInstruction").is_none());
        assert_eq!(clear_tools["contextUpdate"]["tools"], json!([]));
    }

    #[test]
    fn direct_realtime_encoders_match_expected_json() {
        let pcm = vec![0u8, 1, 2, 3, 255, 128];
        let encoded_audio = encode_realtime_audio_json(&pcm);
        let parsed_audio: Value = serde_json::from_str(&encoded_audio).unwrap();
        assert_eq!(
            parsed_audio,
            json!({
                "realtimeInput": {
                    "audio": {
                        "mimeType": "audio/pcm;rate=16000",
                        "data": STANDARD.encode(&pcm),
                    }
                }
            })
        );

        let img = b"fake-jpeg-bytes";
        let expected_img_b64 = STANDARD.encode(img);
        let encoded_video = encode_realtime_video_json("image/jpeg", img).unwrap();
        let parsed_video: Value = serde_json::from_str(&encoded_video).unwrap();
        assert_eq!(
            parsed_video,
            json!({
                "realtimeInput": {
                    "video": {
                        "mimeType": "image/jpeg",
                        "data": expected_img_b64,
                    }
                }
            })
        );

        let tricky_mime = "image/jpeg; note=\"hi\\there\"\n";
        let encoded_tricky = encode_realtime_video_json(tricky_mime, img).unwrap();
        let parsed_tricky: Value = serde_json::from_str(&encoded_tricky).unwrap();
        assert_eq!(
            parsed_tricky,
            json!({
                "realtimeInput": {
                    "video": {
                        "mimeType": tricky_mime,
                        "data": expected_img_b64,
                    }
                }
            })
        );

        assert_eq!(
            serde_json::from_str::<Value>(AUDIO_STREAM_END_JSON).unwrap(),
            json!({
                "realtimeInput": {
                    "audioStreamEnd": true
                }
            })
        );
    }

    #[test]
    fn build_tool_response_message_with_and_without_optionals() {
        let msg = build_tool_response_message(&[
            FunctionResponsePayload {
                id: Some("call-1".to_string()),
                name: "search_web".to_string(),
                response: json!({ "ok": true }),
                scheduling: Some(FunctionResponseScheduling::WhenIdle),
            },
            FunctionResponsePayload {
                id: Some("".to_string()),
                name: "ping".to_string(),
                response: json!({ "pong": 1 }),
                scheduling: None,
            },
        ]);

        let responses = msg["toolResponse"]["functionResponses"].as_array().unwrap();
        assert_eq!(responses.len(), 2);
        assert_eq!(responses[0]["id"], "call-1");
        assert_eq!(responses[0]["scheduling"], "WHEN_IDLE");
        assert!(responses[1].get("id").is_none());
        assert!(responses[1].get("scheduling").is_none());
    }

    #[test]
    fn parse_server_message_full_and_deterministic() {
        let audio_b64 = STANDARD.encode(b"\x01\x02\x03\x04");
        let payload = json!({
            "unknownTopLevel": 123,
            "setupComplete": {},
            "serverContent": {
                "interrupted": true,
                "modelTurn": {
                    "parts": [
                        { "thought": true, "text": "internal reasoning" },
                        { "inlineData": { "mimeType": "audio/pcm;rate=24000", "data": audio_b64 } },
                        { "text": "Hello user!" },
                        { "text": "" }
                    ]
                },
                "inputTranscription": { "text": "hi gemini" },
                "outputTranscription": { "text": "hello user" },
                "turnComplete": true,
                "interactionStatus": "IN_PROGRESS",
                "extraField": "ignored"
            },
            "toolCall": {
                "functionCalls": [
                    { "id": "fc-1", "name": "search_web", "args": { "query": "rust" } },
                    { "id": "", "name": "no_id_fn" }
                ]
            },
            "toolCallCancellation": {
                "ids": ["fc-1", ""]
            },
            "goAway": { "timeLeft": "30s" },
            "sessionResumptionUpdate": {
                "newHandle": "handle-xyz",
                "resumable": true
            }
        });

        let raw = serde_json::to_vec(&payload).unwrap();
        let events = parse_server_message(&raw).unwrap();

        assert_eq!(
            events,
            vec![
                GeminiEvent::SetupComplete,
                GeminiEvent::Interrupted,
                GeminiEvent::AudioChunk {
                    mime_type: "audio/pcm;rate=24000".to_string(),
                    pcm_data: vec![1, 2, 3, 4],
                },
                GeminiEvent::TextDelta {
                    text: "Hello user!".to_string(),
                },
                GeminiEvent::InputTranscript {
                    text: "hi gemini".to_string(),
                },
                GeminiEvent::OutputTranscript {
                    text: "hello user".to_string(),
                },
                GeminiEvent::TurnComplete,
                GeminiEvent::InteractionStatus {
                    status: InteractionStatus::InProgress,
                },
                GeminiEvent::ToolCall {
                    function_calls: vec![
                        FunctionCall {
                            id: Some("fc-1".to_string()),
                            name: "search_web".to_string(),
                            args: json!({ "query": "rust" }),
                        },
                        FunctionCall {
                            id: None,
                            name: "no_id_fn".to_string(),
                            args: json!({}),
                        },
                    ],
                },
                GeminiEvent::ToolCallCancellation {
                    ids: vec!["fc-1".to_string()],
                },
                GeminiEvent::GoAway {
                    time_left: Some("30s".to_string()),
                },
                GeminiEvent::SessionResumptionUpdate {
                    new_handle: Some("handle-xyz".to_string()),
                    resumable: true,
                },
            ]
        );
    }

    #[test]
    fn parse_server_message_ignores_unknown_interaction_status() {
        let payload = json!({
            "serverContent": {
                "interactionStatus": "FUTURE_STATUS"
            },
            "sessionResumptionUpdate": {
                "newHandle": ""
            }
        });
        let events = parse_server_message(&serde_json::to_vec(&payload).unwrap()).unwrap();
        assert_eq!(
            events,
            vec![GeminiEvent::SessionResumptionUpdate {
                new_handle: None,
                resumable: false,
            }]
        );
    }
}
