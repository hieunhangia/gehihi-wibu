use serde_json::{Value, json};
use tokio::sync::broadcast;

use avatar_core::{
    AvatarEmotion, AvatarGesture, AvatarStateCommand, DEFAULT_EMOTION_DURATION_SEC,
    DEFAULT_EMOTION_INTENSITY, MAX_EMOTION_DURATION_SEC, MIN_EMOTION_DURATION_SEC,
    normalize_clip_key,
};
use gemini_live::protocol::{
    FunctionBehavior, FunctionDeclaration, FunctionResponseScheduling,
};
use live_session::tool::{BoxFuture, Tool, ToolOutcome};

pub const SET_AVATAR_STATE_TOOL_NAME: &str = "set_avatar_state";

pub const AVATAR_STATE_SYSTEM_INSTRUCTION: &str = "\
Em có một avatar 3D VRM sống động hiển thị trực tiếp trên màn hình máy tính của senpai. \
Hãy gọi công cụ set_avatar_state một cách tự nhiên khi cảm xúc, tâm trạng hoặc trạng thái hoạt động của em thực sự thay đổi \
(ví dụ: happy, excited, thinking, focused, playful, surprised, concerned, confused, sad, neutral) \
hoặc khi một cử chỉ đầu ngắn (nod, shake_head, tilt_head) phù hợp với câu nói. \
Không gọi dồn dập ở mọi câu ngắn; hãy chọn mức intensity tự nhiên (0.3-0.6 cho trò chuyện thường ngày, 0.7-1.0 khi phản ứng mạnh). \
Tuyệt đối không đọc tên công cụ, tên cảm xúc tiếng Anh, hay nói thành lời rằng em đang đổi biểu cảm.";

/// Parses and validates JSON arguments for `set_avatar_state`.
pub fn parse_avatar_state_args(args: &Value) -> Result<AvatarStateCommand, String> {
    let Some(obj) = args.as_object() else {
        return Err("Invalid arguments: expected a JSON object.".to_string());
    };

    let Some(emotion_raw) = obj.get("emotion").and_then(Value::as_str) else {
        return Err("Missing or invalid 'emotion' argument: expected a string.".to_string());
    };
    let Some(emotion) = AvatarEmotion::from_str_loose(emotion_raw) else {
        return Err(format!(
            "Unknown 'emotion' value '{emotion_raw}'. Expected one of: neutral, happy, excited, thinking, confused, surprised, concerned, sad, playful, focused."
        ));
    };

    let intensity = match obj.get("intensity") {
        None | Some(Value::Null) => DEFAULT_EMOTION_INTENSITY,
        Some(v) => {
            let Some(num) = v.as_f64() else {
                return Err("Invalid 'intensity' argument: expected a finite number.".to_string());
            };
            if !num.is_finite() {
                return Err("Invalid 'intensity' argument: expected a finite number.".to_string());
            }
            (num as f32).clamp(0.0, 1.0)
        }
    };

    let gesture = match obj.get("gesture") {
        None | Some(Value::Null) => AvatarGesture::None,
        Some(v) => {
            let Some(gesture_raw) = v.as_str() else {
                return Err("Invalid 'gesture' argument: expected a string.".to_string());
            };
            let Some(parsed) = AvatarGesture::from_str_loose(gesture_raw) else {
                return Err(format!(
                    "Unknown 'gesture' value '{gesture_raw}'. Expected one of: none, nod, shake_head, tilt_head, wave, shrug."
                ));
            };
            parsed
        }
    };

    let duration_sec = match obj.get("duration_sec") {
        None | Some(Value::Null) => DEFAULT_EMOTION_DURATION_SEC,
        Some(v) => {
            let Some(num) = v.as_f64() else {
                return Err(
                    "Invalid 'duration_sec' argument: expected a finite number.".to_string()
                );
            };
            if !num.is_finite() {
                return Err(
                    "Invalid 'duration_sec' argument: expected a finite number.".to_string()
                );
            }
            (num as f32).clamp(MIN_EMOTION_DURATION_SEC, MAX_EMOTION_DURATION_SEC)
        }
    };

    let animation_clip = match obj.get("animation_clip") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let Some(raw) = v.as_str() else {
                return Err(
                    "Invalid 'animation_clip' argument: expected a string.".to_string()
                );
            };
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
    };

    Ok(AvatarStateCommand {
        emotion,
        intensity,
        gesture,
        duration_sec,
        animation_clip,
    })
}

#[derive(Debug, Clone)]
pub struct SetAvatarStateTool {
    tx: broadcast::Sender<AvatarStateCommand>,
    available_clips: Vec<String>,
    system_instruction: String,
}

impl SetAvatarStateTool {
    /// Creates a `SetAvatarStateTool` publishing commands to an existing broadcast sender.
    pub fn new(tx: broadcast::Sender<AvatarStateCommand>) -> Self {
        Self::with_clips(tx, Vec::new())
    }

    /// Creates a `SetAvatarStateTool` with dynamically discovered action `.vrma` clip names.
    pub fn with_clips(
        tx: broadcast::Sender<AvatarStateCommand>,
        available_clips: Vec<String>,
    ) -> Self {
        let mut normalized: Vec<String> = available_clips
            .into_iter()
            .map(|c| normalize_clip_key(&c))
            .filter(|c| !c.is_empty())
            .collect();
        normalized.sort_unstable();
        normalized.dedup();

        let system_instruction = if normalized.is_empty() {
            format!(
                "{AVATAR_STATE_SYSTEM_INSTRUCTION} Tham số animation_clip chỉ dùng khi có sẵn các clip .vrma hành động trong thư mục animations."
            )
        } else {
            format!(
                "{AVATAR_STATE_SYSTEM_INSTRUCTION} Các clip hoạt ảnh cơ thể (.vrma) hiện có để gọi qua tham số animation_clip: {}.",
                normalized.join(", ")
            )
        };

        Self {
            tx,
            available_clips: normalized,
            system_instruction,
        }
    }

    /// Creates a `SetAvatarStateTool` with known clips along with an initial broadcast receiver.
    pub fn with_channel_and_clips(
        capacity: usize,
        available_clips: Vec<String>,
    ) -> (Self, broadcast::Receiver<AvatarStateCommand>) {
        let (tx, rx) = broadcast::channel(capacity.max(1));
        (Self::with_clips(tx, available_clips), rx)
    }

    /// Subscribes a new receiver to avatar state commands emitted by this tool.
    pub fn subscribe(&self) -> broadcast::Receiver<AvatarStateCommand> {
        self.tx.subscribe()
    }

    fn has_clip(&self, name: &str) -> bool {
        self.available_clips.iter().any(|c| c == name)
    }
}

impl Tool for SetAvatarStateTool {
    fn name(&self) -> &'static str {
        SET_AVATAR_STATE_TOOL_NAME
    }

    fn declaration(&self) -> FunctionDeclaration {
        let emotion_values: Vec<&'static str> =
            AvatarEmotion::ALL.iter().map(|e| e.as_str()).collect();
        let gesture_values: Vec<&'static str> = AvatarGesture::ALL
            .iter()
            .copied()
            .filter(|g| !g.is_body_gesture() || self.has_clip(g.as_str()))
            .map(|g| g.as_str())
            .collect();

        let animation_clip_prop = if self.available_clips.is_empty() {
            json!({
                "type": "string",
                "description": "Optional custom .vrma clip name (from avatars/animations/) to play once."
            })
        } else {
            json!({
                "type": "string",
                "enum": self.available_clips,
                "description": "Optional custom .vrma clip name (from avatars/animations/) to play once."
            })
        };

        FunctionDeclaration {
            name: SET_AVATAR_STATE_TOOL_NAME.to_string(),
            description: "Update the companion avatar's facial expression and optional one-shot gesture silently without interrupting speech.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "emotion": {
                        "type": "string",
                        "enum": emotion_values,
                        "description": "Target facial emotion."
                    },
                    "intensity": {
                        "type": "number",
                        "minimum": 0.0,
                        "maximum": 1.0,
                        "description": "Expression intensity in [0.0, 1.0] (default 0.6)."
                    },
                    "gesture": {
                        "type": "string",
                        "enum": gesture_values,
                        "description": "Optional one-shot body/head gesture (default 'none')."
                    },
                    "duration_sec": {
                        "type": "number",
                        "minimum": 1.0,
                        "maximum": 15.0,
                        "description": "Hold duration in seconds in [1.0, 15.0] before relaxing toward neutral (default 5.0)."
                    },
                    "animation_clip": animation_clip_prop
                },
                "required": ["emotion"]
            }),
            behavior: Some(FunctionBehavior::NonBlocking),
        }
    }

    fn system_instruction(&self) -> Option<&str> {
        Some(&self.system_instruction)
    }

    fn busy_status_text(&self) -> &str {
        ""
    }

    fn non_blocking_scheduling(&self) -> FunctionResponseScheduling {
        FunctionResponseScheduling::Silent
    }

    fn reports_busy_activity(&self) -> bool {
        false
    }

    fn execute<'a>(&'a self, args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let mut cmd = match parse_avatar_state_args(args) {
                Ok(cmd) => cmd,
                Err(msg) => return ToolOutcome::err(msg),
            };

            cmd.animation_clip = cmd
                .animation_clip
                .map(|clip| normalize_clip_key(&clip))
                .filter(|clip| !clip.is_empty());

            if !self.available_clips.is_empty()
                && let Some(clip) = &cmd.animation_clip
                && !self.available_clips.iter().any(|c| c == clip)
            {
                return ToolOutcome::err(format!(
                    "Unknown 'animation_clip' value '{clip}'. Available clips: {}.",
                    self.available_clips.join(", ")
                ));
            }

            if cmd.gesture.is_body_gesture() && !self.has_clip(cmd.gesture.as_str()) {
                cmd.gesture = AvatarGesture::None;
            }

            let _ = self.tx.send(cmd.clone());
            let mut resp = json!({
                "ok": true,
                "emotion": cmd.emotion.as_str(),
                "intensity": cmd.intensity,
                "gesture": cmd.gesture.as_str(),
                "duration_sec": cmd.duration_sec,
            });
            if let Some(clip) = cmd.animation_clip {
                resp["animation_clip"] = json!(clip);
            }
            ToolOutcome::ok(resp)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declaration_and_scheduling_match_spec() {
        let (tx, _rx) = broadcast::channel(8);
        let tool = SetAvatarStateTool::with_clips(tx, Vec::new());
        assert_eq!(tool.name(), SET_AVATAR_STATE_TOOL_NAME);

        let decl = tool.declaration();
        assert_eq!(decl.name, SET_AVATAR_STATE_TOOL_NAME);
        assert_eq!(decl.behavior, Some(FunctionBehavior::NonBlocking));
        assert_eq!(
            tool.non_blocking_scheduling(),
            FunctionResponseScheduling::Silent
        );
        assert_eq!(tool.busy_status_text(), "");
        assert!(!tool.reports_busy_activity());
        assert!(tool.system_instruction().is_some());

        let props = decl.parameters["properties"].as_object().unwrap();
        assert_eq!(props["emotion"]["enum"].as_array().unwrap().len(), 10);
        assert_eq!(props["gesture"]["enum"].as_array().unwrap().len(), 4);
        assert!(props.contains_key("animation_clip"));
        assert!(props["animation_clip"].get("enum").is_none());
    }

    #[tokio::test]
    async fn valid_call_broadcasts_command_and_returns_ok() {
        let (tool, mut rx) = SetAvatarStateTool::with_channel_and_clips(4, vec!["wave".to_string()]);
        let outcome = tool
            .execute(&json!({
                "emotion": "Happy",
                "intensity": 0.85,
                "gesture": "wave",
                "duration_sec": 7.5
            }))
            .await;

        assert!(!outcome.failed);
        assert_eq!(outcome.response["ok"], true);
        assert_eq!(outcome.response["emotion"], "happy");
        assert_eq!(outcome.response["gesture"], "wave");
        assert!((outcome.response["intensity"].as_f64().unwrap() - 0.85).abs() < 1e-6);
        assert!((outcome.response["duration_sec"].as_f64().unwrap() - 7.5).abs() < 1e-6);

        let cmd = rx.try_recv().unwrap();
        assert_eq!(cmd.emotion, AvatarEmotion::Happy);
        assert!((cmd.intensity - 0.85).abs() < 1e-6);
        assert_eq!(cmd.gesture, AvatarGesture::Wave);
        assert!((cmd.duration_sec - 7.5).abs() < 1e-6);
    }

    #[tokio::test]
    async fn defaults_and_clamping_work_as_specified() {
        let (tx, mut rx) = broadcast::channel(4);
        let tool = SetAvatarStateTool::with_clips(tx, Vec::new());

        let outcome_defaults = tool.execute(&json!({ "emotion": "thinking" })).await;
        assert!(!outcome_defaults.failed);
        let cmd_defaults = rx.try_recv().unwrap();
        assert_eq!(cmd_defaults.emotion, AvatarEmotion::Thinking);
        assert_eq!(cmd_defaults.intensity, DEFAULT_EMOTION_INTENSITY);
        assert_eq!(cmd_defaults.gesture, AvatarGesture::None);
        assert_eq!(cmd_defaults.duration_sec, DEFAULT_EMOTION_DURATION_SEC);

        let outcome_clamped = tool
            .execute(&json!({
                "emotion": "excited",
                "intensity": 5.0,
                "duration_sec": 0.1
            }))
            .await;
        assert!(!outcome_clamped.failed);
        let cmd_clamped = rx.try_recv().unwrap();
        assert_eq!(cmd_clamped.intensity, 1.0);
        assert_eq!(cmd_clamped.duration_sec, MIN_EMOTION_DURATION_SEC);

        let outcome_clamped_high = tool
            .execute(&json!({
                "emotion": "sad",
                "intensity": -2.0,
                "duration_sec": 99.0
            }))
            .await;
        assert!(!outcome_clamped_high.failed);
        let cmd_clamped_high = rx.try_recv().unwrap();
        assert_eq!(cmd_clamped_high.intensity, 0.0);
        assert_eq!(cmd_clamped_high.duration_sec, MAX_EMOTION_DURATION_SEC);
    }

    #[tokio::test]
    async fn invalid_arguments_fail_cleanly() {
        let (tx, mut rx) = broadcast::channel(4);
        let tool = SetAvatarStateTool::with_clips(tx, Vec::new());

        let invalid_cases = vec![
            json!("happy"),
            json!({}),
            json!({ "emotion": true }),
            json!({ "emotion": "angry" }),
            json!({ "emotion": "happy", "gesture": "flip" }),
            json!({ "emotion": "happy", "gesture": 123 }),
            json!({ "emotion": "happy", "intensity": "high" }),
            json!({ "emotion": "happy", "duration_sec": "5" }),
            json!({ "emotion": "happy", "animation_clip": 42 }),
            json!({ "emotion": "happy", "animation_clip": true }),
        ];

        for args in invalid_cases {
            let outcome = tool.execute(&args).await;
            assert!(outcome.failed, "expected failure for {args}");
            assert!(outcome.response.get("error").is_some());
        }

        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn execute_succeeds_with_zero_subscribers() {
        let (tx, rx) = broadcast::channel(4);
        let tool = SetAvatarStateTool::with_clips(tx, Vec::new());
        drop(rx);

        let outcome = tool
            .execute(&json!({ "emotion": "playful", "gesture": "nod" }))
            .await;
        assert!(!outcome.failed);
        assert_eq!(outcome.response["ok"], true);
    }

    #[tokio::test]
    async fn gestures_and_animation_clip_parse_cleanly() {
        let (tool, mut rx) = SetAvatarStateTool::with_channel_and_clips(
            8,
            vec![
                "wave".to_string(),
                "shrug".to_string(),
                "custom_dance".to_string(),
            ],
        );
        for (raw, expected) in [
            ("nod", AvatarGesture::Nod),
            ("shake_head", AvatarGesture::ShakeHead),
            ("tilt_head", AvatarGesture::TiltHead),
            ("wave", AvatarGesture::Wave),
            ("shrug", AvatarGesture::Shrug),
        ] {
            let outcome = tool
                .execute(&json!({
                    "emotion": "happy",
                    "gesture": raw,
                    "animation_clip": "  Custom-Dance  "
                }))
                .await;
            assert!(!outcome.failed);
            assert_eq!(outcome.response["gesture"], raw);
            assert_eq!(outcome.response["animation_clip"], "custom_dance");
            let cmd = rx.try_recv().unwrap();
            assert_eq!(cmd.gesture, expected);
            assert_eq!(cmd.animation_clip.as_deref(), Some("custom_dance"));
        }

        let empty_clip = tool
            .execute(&json!({
                "emotion": "neutral",
                "animation_clip": "   "
            }))
            .await;
        assert!(!empty_clip.failed);
        assert!(empty_clip.response.get("animation_clip").is_none());
        let cmd = rx.try_recv().unwrap();
        assert_eq!(cmd.animation_clip, None);
    }

    #[tokio::test]
    async fn with_clips_emits_dynamic_enum_updates_instruction_and_validates() {
        let (tool, mut rx) = SetAvatarStateTool::with_channel_and_clips(
            8,
            vec![
                "Wave".to_string(),
                "  bow  ".to_string(),
                "dance-01".to_string(),
                "wave".to_string(),
                "".to_string(),
            ],
        );

        let decl = tool.declaration();
        let props = decl.parameters["properties"].as_object().unwrap();
        assert_eq!(
            props["animation_clip"]["enum"],
            json!(["bow", "dance_01", "wave"])
        );

        let instr = tool.system_instruction().unwrap();
        assert!(instr.contains("bow, dance_01, wave"));

        let ok = tool
            .execute(&json!({
                "emotion": "happy",
                "animation_clip": "DANCE 01"
            }))
            .await;
        assert!(!ok.failed);
        assert_eq!(ok.response["animation_clip"], "dance_01");
        let cmd = rx.try_recv().unwrap();
        assert_eq!(cmd.animation_clip.as_deref(), Some("dance_01"));

        let err = tool
            .execute(&json!({
                "emotion": "happy",
                "animation_clip": "backflip"
            }))
            .await;
        assert!(err.failed);
        assert!(err.response["error"].as_str().unwrap().contains("backflip"));
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn body_gesture_without_matching_vrma_clip_is_filtered_and_downgraded() {
        let (tx_no_clips, mut rx_no_clips) = broadcast::channel(4);
        let tool_no_clips = SetAvatarStateTool::with_clips(tx_no_clips, Vec::new());
        let decl_no_clips = tool_no_clips.declaration();
        let gesture_enum_no_clips = decl_no_clips.parameters["properties"]["gesture"]["enum"]
            .as_array()
            .unwrap();
        assert_eq!(
            gesture_enum_no_clips,
            &vec![json!("none"), json!("nod"), json!("shake_head"), json!("tilt_head")]
        );

        let outcome = tool_no_clips
            .execute(&json!({
                "emotion": "happy",
                "gesture": "wave"
            }))
            .await;
        assert!(!outcome.failed);
        assert_eq!(outcome.response["gesture"], "none");
        let cmd = rx_no_clips.try_recv().unwrap();
        assert_eq!(cmd.gesture, AvatarGesture::None);

        let (tool_with_wave, mut rx_with_wave) =
            SetAvatarStateTool::with_channel_and_clips(4, vec!["wave".to_string()]);
        let decl_with_wave = tool_with_wave.declaration();
        let gesture_enum_with_wave = decl_with_wave.parameters["properties"]["gesture"]["enum"]
            .as_array()
            .unwrap();
        assert_eq!(gesture_enum_with_wave.len(), 5);
        assert!(gesture_enum_with_wave.contains(&json!("wave")));
        assert!(!gesture_enum_with_wave.contains(&json!("shrug")));

        let ok = tool_with_wave
            .execute(&json!({
                "emotion": "happy",
                "gesture": "wave"
            }))
            .await;
        assert!(!ok.failed);
        assert_eq!(ok.response["gesture"], "wave");
        let cmd = rx_with_wave.try_recv().unwrap();
        assert_eq!(cmd.gesture, AvatarGesture::Wave);
    }
}
