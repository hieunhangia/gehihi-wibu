pub mod avatar_state;
pub mod click_screen;
pub mod clipboard;
pub mod device_control;
pub mod drag_screen;
pub mod grounding;
pub mod policy;
pub mod press_hotkey;
pub mod scroll_screen;
pub mod system_control;
pub mod type_text;
pub mod verification;
pub mod wait;
pub mod web_search;

use std::sync::Arc;

use anyhow::Result;
use avatar_core::AvatarStateCommand;
use live_session::ToolRegistry;
use tavily_client::TavilyClient;
use tokio::sync::broadcast;

pub use avatar_state::{SET_AVATAR_STATE_TOOL_NAME, SetAvatarStateTool};
pub use click_screen::{CLICK_SCREEN_TOOL_NAME, ClickScreenTool};
pub use clipboard::{CLIPBOARD_TOOL_NAME, ClipboardTool};
pub use device_control::{DEVICE_CONTROL_TOOL_NAME, DeviceControlTool};
pub use drag_screen::{DRAG_SCREEN_TOOL_NAME, DragScreenTool};
pub use grounding::{GroundingPoint, GroundingResult, ScreenGrounder, VlmScreenGrounder};
pub use policy::DesktopToolPolicy;
pub use press_hotkey::{PRESS_HOTKEY_TOOL_NAME, PressHotkeyTool};
pub use scroll_screen::{SCROLL_SCREEN_TOOL_NAME, ScrollScreenTool};
pub use system_control::{SYSTEM_CONTROL_TOOL_NAME, SystemControlTool};
pub use type_text::{TYPE_TEXT_BUSY_STATUS_TEXT, TYPE_TEXT_TOOL_NAME, TypeTextTool};
pub use wait::{WAIT_TOOL_NAME, WaitTool};
pub use web_search::{WEB_SEARCH_TOOL_NAME, WebSearchTool};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolEnableConfig {
    pub web_search: bool,
    pub type_text: bool,
    pub set_avatar_state: bool,
    pub press_hotkey: bool,
    pub clipboard: bool,
    pub wait: bool,
    pub click_screen: bool,
    pub scroll_screen: bool,
    pub drag_screen: bool,
    pub system_control: bool,
    pub device_control: bool,
}

impl Default for ToolEnableConfig {
    fn default() -> Self {
        Self {
            web_search: true,
            type_text: true,
            set_avatar_state: true,
            press_hotkey: true,
            clipboard: true,
            wait: true,
            click_screen: true,
            scroll_screen: true,
            drag_screen: true,
            system_control: true,
            device_control: cfg!(target_os = "android"),
        }
    }
}

#[derive(Clone, Default)]
pub struct PlatformToolPorts {
    pub typer: Option<Arc<dyn platform_ports::TextTyper>>,
    pub keyboard: Option<Arc<dyn platform_ports::KeyboardPort>>,
    pub clipboard: Option<Arc<dyn platform_ports::ClipboardPort>>,
    pub pointer: Option<Arc<dyn platform_ports::PointerPort>>,
    pub snapshot: Option<Arc<dyn platform_ports::ScreenSnapshotPort>>,
    pub system_control: Option<Arc<dyn platform_ports::SystemControlPort>>,
    pub device_control: Option<Arc<dyn platform_ports::DeviceControlPort>>,
    pub grounder: Option<Arc<dyn ScreenGrounder>>,
}

#[derive(Debug, Clone)]
pub struct BuiltinToolsConfig {
    pub tavily_api_key: Option<String>,
    pub tavily_api_url: String,
    pub available_animation_clips: Vec<String>,
    pub vlm: Option<vlm_client::VlmClientConfig>,
    pub enabled_tools: ToolEnableConfig,
}

impl Default for BuiltinToolsConfig {
    fn default() -> Self {
        Self {
            tavily_api_key: None,
            tavily_api_url: tavily_client::DEFAULT_TAVILY_API_URL.to_string(),
            available_animation_clips: Vec::new(),
            vlm: None,
            enabled_tools: ToolEnableConfig::default(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct BuiltinToolBundle {
    pub registry: ToolRegistry,
    pub avatar_state_tx: broadcast::Sender<AvatarStateCommand>,
}

impl BuiltinToolBundle {
    pub fn subscribe_avatar_state(&self) -> broadcast::Receiver<AvatarStateCommand> {
        self.avatar_state_tx.subscribe()
    }
}

/// Build a `ToolRegistry` populated with all enabled built-in agent tools using default platform ports.
pub fn build_builtin_tools(config: &BuiltinToolsConfig) -> Result<BuiltinToolBundle> {
    build_builtin_tools_with_ports(config, PlatformToolPorts::default())
}

/// Build a `ToolRegistry` populated with all enabled built-in agent tools using injected OS ports where provided.
pub fn build_builtin_tools_with_ports(
    config: &BuiltinToolsConfig,
    ports: PlatformToolPorts,
) -> Result<BuiltinToolBundle> {
    let vlm_grounder: Option<Arc<dyn ScreenGrounder>> = match ports.grounder {
        Some(grounder) => Some(grounder),
        None => match &config.vlm {
            Some(vlm_cfg) => {
                let client = vlm_client::VlmClient::new(vlm_cfg.clone())?;
                Some(Arc::new(VlmScreenGrounder::new(client)))
            }
            None => None,
        },
    };

    let has_click = config.enabled_tools.click_screen && vlm_grounder.is_some();
    let has_drag = config.enabled_tools.drag_screen && vlm_grounder.is_some();
    let has_scroll = config.enabled_tools.scroll_screen;

    if (config.enabled_tools.click_screen || config.enabled_tools.drag_screen)
        && vlm_grounder.is_none()
    {
        tracing::info!(
            "Skipping VLM pointer tools (click_screen/drag_screen) because VLM grounding is not configured"
        );
    }

    let mut registry = ToolRegistry::new();
    if config.enabled_tools.web_search
        && let Some(api_key) = config.tavily_api_key.as_deref()
    {
        let client = TavilyClient::new(api_key, &config.tavily_api_url)?;
        registry.register(WebSearchTool::new(client))?;
    }
    let input_lock = Arc::new(tokio::sync::Mutex::new(()));
    let mut fallback_control: Option<desktop_io::control::DesktopControlPorts> = None;

    if config.enabled_tools.device_control && ports.device_control.is_none() {
        anyhow::bail!("device_control tool requires an injected DeviceControlPort");
    }

    if config.enabled_tools.type_text {
        let typer = ports.typer.clone().unwrap_or_else(|| {
            Arc::clone(
                &fallback_control
                    .get_or_insert_with(desktop_io::control::create_platform_control_ports)
                    .typer,
            )
        });
        let snapshot = ports.snapshot.clone().unwrap_or_else(|| {
            Arc::clone(
                &fallback_control
                    .get_or_insert_with(desktop_io::control::create_platform_control_ports)
                    .snapshot,
            )
        });
        registry.register(
            TypeTextTool::with_exec_lock(typer, Arc::clone(&input_lock)).with_snapshot(snapshot),
        )?;
    }
    if config.enabled_tools.press_hotkey {
        let keyboard = ports.keyboard.clone().unwrap_or_else(|| {
            Arc::clone(
                &fallback_control
                    .get_or_insert_with(desktop_io::control::create_platform_control_ports)
                    .keyboard,
            )
        });
        let snapshot = ports.snapshot.clone().unwrap_or_else(|| {
            Arc::clone(
                &fallback_control
                    .get_or_insert_with(desktop_io::control::create_platform_control_ports)
                    .snapshot,
            )
        });
        registry.register(
            PressHotkeyTool::with_exec_lock(keyboard, Arc::clone(&input_lock))
                .with_snapshot(snapshot),
        )?;
    }
    if config.enabled_tools.clipboard {
        let clipboard = ports.clipboard.clone().unwrap_or_else(|| {
            Arc::clone(
                &fallback_control
                    .get_or_insert_with(desktop_io::control::create_platform_control_ports)
                    .clipboard,
            )
        });
        registry.register(ClipboardTool::with_exec_lock(
            clipboard,
            Arc::clone(&input_lock),
        ))?;
    }
    if has_click && let Some(grounder) = vlm_grounder.as_ref() {
        let snapshot = ports.snapshot.clone().unwrap_or_else(|| {
            Arc::clone(
                &fallback_control
                    .get_or_insert_with(desktop_io::control::create_platform_control_ports)
                    .snapshot,
            )
        });
        let pointer = ports.pointer.clone().unwrap_or_else(|| {
            Arc::clone(
                &fallback_control
                    .get_or_insert_with(desktop_io::control::create_platform_control_ports)
                    .pointer,
            )
        });
        registry.register(ClickScreenTool::with_exec_lock(
            Arc::clone(grounder),
            snapshot,
            pointer,
            Arc::clone(&input_lock),
        ))?;
    }
    if has_scroll {
        let snapshot = ports.snapshot.clone().unwrap_or_else(|| {
            Arc::clone(
                &fallback_control
                    .get_or_insert_with(desktop_io::control::create_platform_control_ports)
                    .snapshot,
            )
        });
        let pointer = ports.pointer.clone().unwrap_or_else(|| {
            Arc::clone(
                &fallback_control
                    .get_or_insert_with(desktop_io::control::create_platform_control_ports)
                    .pointer,
            )
        });
        registry.register(ScrollScreenTool::with_exec_lock(
            vlm_grounder.clone(),
            snapshot,
            pointer,
            Arc::clone(&input_lock),
        ))?;
    }
    if has_drag && let Some(grounder) = vlm_grounder.as_ref() {
        let snapshot = ports.snapshot.clone().unwrap_or_else(|| {
            Arc::clone(
                &fallback_control
                    .get_or_insert_with(desktop_io::control::create_platform_control_ports)
                    .snapshot,
            )
        });
        let pointer = ports.pointer.clone().unwrap_or_else(|| {
            Arc::clone(
                &fallback_control
                    .get_or_insert_with(desktop_io::control::create_platform_control_ports)
                    .pointer,
            )
        });
        registry.register(DragScreenTool::with_exec_lock(
            Arc::clone(grounder),
            snapshot,
            pointer,
            Arc::clone(&input_lock),
        ))?;
    }
    if config.enabled_tools.device_control
        && let Some(device_port) = ports.device_control
    {
        let snapshot = ports.snapshot.clone().unwrap_or_else(|| {
            Arc::clone(
                &fallback_control
                    .get_or_insert_with(desktop_io::control::create_platform_control_ports)
                    .snapshot,
            )
        });
        registry.register(
            DeviceControlTool::with_exec_lock(device_port, Arc::clone(&input_lock))
                .with_snapshot(snapshot),
        )?;
    }
    if config.enabled_tools.system_control {
        let sys_port = ports
            .system_control
            .unwrap_or_else(desktop_io::control::create_platform_system_control);
        registry.register(SystemControlTool::new(sys_port))?;
    }
    if config.enabled_tools.wait {
        registry.register(WaitTool::new().with_exec_lock(Arc::clone(&input_lock)))?;
    }
    let (avatar_state_tx, _avatar_rx) = broadcast::channel(32);
    if config.enabled_tools.set_avatar_state {
        registry.register(SetAvatarStateTool::with_clips(
            avatar_state_tx.clone(),
            config.available_animation_clips.clone(),
        ))?;
    }

    tracing::info!(tools = ?registry.names(), "Registered built-in agent tools");

    Ok(BuiltinToolBundle {
        registry,
        avatar_state_tx,
    })
}

#[cfg(test)]
mod tests {
    use chrono::{Local, TimeZone};
    use gemini_live::protocol::FunctionResponseScheduling;
    use live_session::build_effective_system_instruction;

    use super::*;

    #[test]
    fn build_builtin_tools_with_and_without_tavily_key() {
        let without_search = build_builtin_tools(&BuiltinToolsConfig::default()).unwrap();
        assert!(!without_search.registry.is_empty());
        assert_eq!(without_search.registry.len(), 7);
        assert!(without_search.registry.contains(TYPE_TEXT_TOOL_NAME));
        assert!(without_search.registry.contains(PRESS_HOTKEY_TOOL_NAME));
        assert!(without_search.registry.contains(CLIPBOARD_TOOL_NAME));
        assert!(without_search.registry.contains(SCROLL_SCREEN_TOOL_NAME));
        assert!(without_search.registry.contains(SYSTEM_CONTROL_TOOL_NAME));
        assert!(!without_search.registry.contains(CLICK_SCREEN_TOOL_NAME));
        assert!(!without_search.registry.contains(DRAG_SCREEN_TOOL_NAME));
        assert!(without_search.registry.contains(WAIT_TOOL_NAME));
        assert!(without_search.registry.contains(SET_AVATAR_STATE_TOOL_NAME));
        assert!(!without_search.registry.contains(WEB_SEARCH_TOOL_NAME));
        let _rx = without_search.subscribe_avatar_state();
        assert!(
            !without_search
                .registry
                .reports_busy_activity(SET_AVATAR_STATE_TOOL_NAME)
        );
        assert!(
            without_search
                .registry
                .reports_busy_activity(TYPE_TEXT_TOOL_NAME)
        );
        assert_eq!(
            without_search
                .registry
                .resolve_scheduling(SET_AVATAR_STATE_TOOL_NAME, None),
            Some(FunctionResponseScheduling::Silent)
        );
        assert_eq!(
            without_search.registry.names(),
            vec![
                TYPE_TEXT_TOOL_NAME,
                PRESS_HOTKEY_TOOL_NAME,
                CLIPBOARD_TOOL_NAME,
                SCROLL_SCREEN_TOOL_NAME,
                SYSTEM_CONTROL_TOOL_NAME,
                WAIT_TOOL_NAME,
                SET_AVATAR_STATE_TOOL_NAME,
            ]
        );

        let with_search = build_builtin_tools(&BuiltinToolsConfig {
            tavily_api_key: Some("tvly-123".to_string()),
            ..Default::default()
        })
        .unwrap();
        assert!(!with_search.registry.is_empty());
        assert_eq!(with_search.registry.len(), 8);
        assert!(with_search.registry.contains(WEB_SEARCH_TOOL_NAME));
        assert!(with_search.registry.contains(TYPE_TEXT_TOOL_NAME));
        assert!(with_search.registry.contains(PRESS_HOTKEY_TOOL_NAME));
        assert!(with_search.registry.contains(CLIPBOARD_TOOL_NAME));
        assert!(with_search.registry.contains(SCROLL_SCREEN_TOOL_NAME));
        assert!(with_search.registry.contains(SYSTEM_CONTROL_TOOL_NAME));
        assert!(with_search.registry.contains(WAIT_TOOL_NAME));
        assert!(with_search.registry.contains(SET_AVATAR_STATE_TOOL_NAME));
        let _rx = with_search.subscribe_avatar_state();
        assert_eq!(
            with_search.registry.names(),
            vec![
                WEB_SEARCH_TOOL_NAME,
                TYPE_TEXT_TOOL_NAME,
                PRESS_HOTKEY_TOOL_NAME,
                CLIPBOARD_TOOL_NAME,
                SCROLL_SCREEN_TOOL_NAME,
                SYSTEM_CONTROL_TOOL_NAME,
                WAIT_TOOL_NAME,
                SET_AVATAR_STATE_TOOL_NAME,
            ]
        );
    }

    #[test]
    fn prompt_includes_web_search_instruction_when_registered() {
        let now = Local.with_ymd_and_hms(2026, 12, 14, 11, 15, 0).unwrap();

        let empty_tools = ToolRegistry::new();
        let without_tool = build_effective_system_instruction(&empty_tools, now, true, true, false);
        assert!(!without_tool.contains("web_search"));

        let mut with_tools = ToolRegistry::new();
        let client = TavilyClient::new("tvly-key", "https://api.tavily.com/search").unwrap();
        with_tools.register(WebSearchTool::new(client)).unwrap();

        let with_tool = build_effective_system_instruction(&with_tools, now, true, true, false);
        assert!(with_tool.contains("web_search"));
    }

    #[test]
    fn prompt_includes_type_text_guidance_when_registered() {
        let now = Local.with_ymd_and_hms(2026, 12, 14, 11, 15, 0).unwrap();

        let empty_tools = ToolRegistry::new();
        let without_type_text =
            build_effective_system_instruction(&empty_tools, now, true, true, false);
        assert!(!without_type_text.contains(TYPE_TEXT_TOOL_NAME));

        let mut with_tools = ToolRegistry::new();
        with_tools.register(TypeTextTool::platform_default()).unwrap();

        let with_type_text =
            build_effective_system_instruction(&with_tools, now, true, true, false);
        assert!(with_type_text.contains(TYPE_TEXT_TOOL_NAME));
        assert!(with_type_text.contains("only when it helps fulfill the user's request"));
        assert!(with_type_text.contains("without asking for confirmation again"));
        assert!(with_type_text.contains("never include newlines/Enter"));
    }

    #[test]
    fn tool_enable_config_defaults() {
        let cfg = ToolEnableConfig::default();
        assert!(cfg.web_search);
        assert!(cfg.type_text);
        assert!(cfg.set_avatar_state);
        assert!(cfg.press_hotkey);
        assert!(cfg.clipboard);
        assert!(cfg.wait);
        assert!(cfg.click_screen);
        assert!(cfg.scroll_screen);
        assert!(cfg.drag_screen);
        assert!(cfg.system_control);
        assert_eq!(cfg.device_control, cfg!(target_os = "android"));
    }

    #[test]
    fn build_builtin_tools_respects_enable_flags() {
        let cfg = BuiltinToolsConfig {
            tavily_api_key: Some("tvly-123".to_string()),
            enabled_tools: ToolEnableConfig {
                web_search: false,
                type_text: false,
                set_avatar_state: false,
                press_hotkey: false,
                clipboard: false,
                wait: false,
                click_screen: false,
                scroll_screen: false,
                drag_screen: false,
                system_control: false,
                device_control: false,
            },
            ..Default::default()
        };

        let bundle = build_builtin_tools(&cfg).unwrap();
        assert!(bundle.registry.is_empty());
        assert!(!bundle.registry.contains(WEB_SEARCH_TOOL_NAME));
        assert!(!bundle.registry.contains(TYPE_TEXT_TOOL_NAME));
        assert!(!bundle.registry.contains(PRESS_HOTKEY_TOOL_NAME));
        assert!(!bundle.registry.contains(CLIPBOARD_TOOL_NAME));
        assert!(!bundle.registry.contains(SCROLL_SCREEN_TOOL_NAME));
        assert!(!bundle.registry.contains(CLICK_SCREEN_TOOL_NAME));
        assert!(!bundle.registry.contains(DRAG_SCREEN_TOOL_NAME));
        assert!(!bundle.registry.contains(WAIT_TOOL_NAME));
        assert!(!bundle.registry.contains(SYSTEM_CONTROL_TOOL_NAME));
        assert!(!bundle.registry.contains(SET_AVATAR_STATE_TOOL_NAME));

        let mut rx = bundle.subscribe_avatar_state();
        let cmd = AvatarStateCommand {
            emotion: avatar_core::AvatarEmotion::Happy,
            intensity: 0.5,
            gesture: avatar_core::AvatarGesture::None,
            duration_sec: avatar_core::DEFAULT_EMOTION_DURATION_SEC,
            animation_clip: None,
        };
        bundle.avatar_state_tx.send(cmd.clone()).unwrap();
        assert_eq!(rx.try_recv().unwrap(), cmd);

        // Disabling only web_search leaves the remaining default tools registered
        let only_no_search = build_builtin_tools(&BuiltinToolsConfig {
            tavily_api_key: Some("tvly-123".to_string()),
            enabled_tools: ToolEnableConfig {
                web_search: false,
                ..Default::default()
            },
            ..Default::default()
        })
        .unwrap();
        assert_eq!(
            only_no_search.registry.names(),
            vec![
                TYPE_TEXT_TOOL_NAME,
                PRESS_HOTKEY_TOOL_NAME,
                CLIPBOARD_TOOL_NAME,
                SCROLL_SCREEN_TOOL_NAME,
                SYSTEM_CONTROL_TOOL_NAME,
                WAIT_TOOL_NAME,
                SET_AVATAR_STATE_TOOL_NAME,
            ]
        );

        // Individual toggles for press_hotkey, clipboard, wait, type_text, set_avatar_state
        let no_control_tools = build_builtin_tools(&BuiltinToolsConfig {
            tavily_api_key: Some("tvly-123".to_string()),
            enabled_tools: ToolEnableConfig {
                type_text: false,
                press_hotkey: false,
                clipboard: false,
                scroll_screen: false,
                system_control: false,
                ..Default::default()
            },
            ..Default::default()
        })
        .unwrap();
        assert_eq!(
            no_control_tools.registry.names(),
            vec![
                WEB_SEARCH_TOOL_NAME,
                WAIT_TOOL_NAME,
                SET_AVATAR_STATE_TOOL_NAME,
            ]
        );

        let no_wait_or_avatar = build_builtin_tools(&BuiltinToolsConfig {
            enabled_tools: ToolEnableConfig {
                wait: false,
                set_avatar_state: false,
                ..Default::default()
            },
            ..Default::default()
        })
        .unwrap();
        assert_eq!(
            no_wait_or_avatar.registry.names(),
            vec![
                TYPE_TEXT_TOOL_NAME,
                PRESS_HOTKEY_TOOL_NAME,
                CLIPBOARD_TOOL_NAME,
                SCROLL_SCREEN_TOOL_NAME,
                SYSTEM_CONTROL_TOOL_NAME,
            ]
        );
    }

    #[test]
    fn build_builtin_tools_registers_vlm_pointer_tools_when_configured() {
        let vlm_cfg = vlm_client::VlmClientConfig {
            profile: vlm_client::GroundingProfile::Holo3_1,
            base_url: "http://127.0.0.1:8000/v1".to_string(),
            model: None,
            api_key: None,
            timeout: vlm_client::DEFAULT_VLM_TIMEOUT,
        };

        let with_vlm = build_builtin_tools(&BuiltinToolsConfig {
            vlm: Some(vlm_cfg.clone()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(
            with_vlm.registry.names(),
            vec![
                TYPE_TEXT_TOOL_NAME,
                PRESS_HOTKEY_TOOL_NAME,
                CLIPBOARD_TOOL_NAME,
                CLICK_SCREEN_TOOL_NAME,
                SCROLL_SCREEN_TOOL_NAME,
                DRAG_SCREEN_TOOL_NAME,
                SYSTEM_CONTROL_TOOL_NAME,
                WAIT_TOOL_NAME,
                SET_AVATAR_STATE_TOOL_NAME,
            ]
        );

        let disabled_pointer = build_builtin_tools(&BuiltinToolsConfig {
            vlm: Some(vlm_cfg),
            enabled_tools: ToolEnableConfig {
                click_screen: false,
                scroll_screen: false,
                drag_screen: false,
                ..Default::default()
            },
            ..Default::default()
        })
        .unwrap();
        assert!(!disabled_pointer.registry.contains(CLICK_SCREEN_TOOL_NAME));
        assert!(!disabled_pointer.registry.contains(SCROLL_SCREEN_TOOL_NAME));
        assert!(!disabled_pointer.registry.contains(DRAG_SCREEN_TOOL_NAME));
    }

    #[test]
    fn build_builtin_tools_rejects_invalid_vlm_config() {
        let cfg = BuiltinToolsConfig {
            vlm: Some(vlm_client::VlmClientConfig {
                profile: vlm_client::GroundingProfile::Holo3_1,
                base_url: "not-a-url".to_string(),
                model: None,
                api_key: None,
                timeout: vlm_client::DEFAULT_VLM_TIMEOUT,
            }),
            ..Default::default()
        };
        assert!(build_builtin_tools(&cfg).is_err());
    }

    #[test]
    fn all_registered_builtin_tools_have_expected_behavior_and_scheduling() {
        use gemini_live::protocol::ThinkingLevel;

        let vlm_cfg = vlm_client::VlmClientConfig {
            profile: vlm_client::GroundingProfile::Holo3_1,
            base_url: "http://127.0.0.1:8000/v1".to_string(),
            model: None,
            api_key: None,
            timeout: vlm_client::DEFAULT_VLM_TIMEOUT,
        };
        let bundle = build_builtin_tools(&BuiltinToolsConfig {
            tavily_api_key: Some("tvly-123".to_string()),
            vlm: Some(vlm_cfg),
            ..Default::default()
        })
        .unwrap();

        let decls = bundle.registry.declarations_for(None);
        assert_eq!(decls.len(), 10);
        for decl in &decls {
            let pure_wire = serde_json::to_value(&decl.declaration).unwrap();
            assert!(
                pure_wire.get("behavior").is_none(),
                "expected pure declaration '{}' to omit behavior",
                decl.declaration.name
            );
            let wire = serde_json::to_value(decl).unwrap();
            let (expected_behavior, expected_scheduling) =
                if decl.declaration.name == SET_AVATAR_STATE_TOOL_NAME {
                    ("NON_BLOCKING", Some(FunctionResponseScheduling::Silent))
                } else {
                    ("BLOCKING", None)
                };
            assert_eq!(
                wire["behavior"], expected_behavior,
                "unexpected behavior for tool '{}'",
                decl.declaration.name
            );
            assert_eq!(
                bundle
                    .registry
                    .resolve_scheduling(&decl.declaration.name, None),
                expected_scheduling,
                "unexpected scheduling for tool '{}' at thinking_level=None",
                decl.declaration.name
            );
            assert_eq!(
                bundle
                    .registry
                    .resolve_scheduling(&decl.declaration.name, Some(ThinkingLevel::Minimal)),
                expected_scheduling,
                "unexpected scheduling for tool '{}' at thinking_level=Minimal",
                decl.declaration.name
            );
            assert_eq!(
                bundle
                    .registry
                    .resolve_scheduling(&decl.declaration.name, Some(ThinkingLevel::Low)),
                None,
                "unexpected scheduling for tool '{}' at thinking_level=Low",
                decl.declaration.name
            );
        }

        let low_decls = bundle.registry.declarations_for(Some(ThinkingLevel::Low));
        assert_eq!(low_decls.len(), 10);
        for decl in &low_decls {
            let wire = serde_json::to_value(decl).unwrap();
            assert_eq!(
                wire["behavior"], "NON_BLOCKING",
                "expected tool '{}' to serialize as NON_BLOCKING under Low thinking",
                decl.declaration.name
            );
        }
    }

    #[test]
    fn build_builtin_tools_with_ports_errors_when_device_control_enabled_without_port() {
        let cfg = BuiltinToolsConfig {
            enabled_tools: ToolEnableConfig {
                web_search: false,
                type_text: false,
                set_avatar_state: false,
                press_hotkey: false,
                clipboard: false,
                wait: false,
                click_screen: false,
                scroll_screen: false,
                drag_screen: false,
                system_control: false,
                device_control: true,
            },
            ..Default::default()
        };

        let err = build_builtin_tools_with_ports(&cfg, PlatformToolPorts::default())
            .expect_err("expected error when device_control enabled without injected port");
        assert!(
            err.to_string()
                .contains("device_control tool requires an injected DeviceControlPort"),
            "unexpected error: {err}"
        );
    }

    #[tokio::test]
    async fn build_builtin_tools_with_ports_wires_device_and_system_control() {
        use platform_ports::{
            BatteryInfo, BrightnessInfo, ClickNodeResult, ClickNodeTarget, ConnectivityInfo,
            DeviceControlPort, DeviceNavAction, InstalledAppInfo, LaunchedAppInfo, MediaAction,
            ScreenSnapshot, ScreenSnapshotPort, SettingsTarget, SystemControlPort, SystemStatus,
            UiTreeSnapshot, VolumeInfo,
        };
        use serde_json::json;

        struct StubSnapshot;
        impl ScreenSnapshotPort for StubSnapshot {
            fn capture_snapshot(
                &self,
                _max_dimension: u32,
                _jpeg_quality: u8,
            ) -> anyhow::Result<ScreenSnapshot> {
                Ok(ScreenSnapshot {
                    mime_type: "image/jpeg",
                    data: b"fake-jpg".as_slice().into(),
                    width: 100,
                    height: 200,
                    source_width: 100,
                    source_height: 200,
                })
            }
        }

        struct StubDevice;
        impl DeviceControlPort for StubDevice {
            fn navigate(&self, _action: DeviceNavAction) -> anyhow::Result<()> {
                Ok(())
            }
            fn open_app(&self, query: &str) -> anyhow::Result<LaunchedAppInfo> {
                Ok(LaunchedAppInfo {
                    package_name: "com.example.stub".to_string(),
                    label: query.to_string(),
                })
            }
            fn list_apps(
                &self,
                _filter: Option<&str>,
                _limit: usize,
            ) -> anyhow::Result<Vec<InstalledAppInfo>> {
                Ok(vec![InstalledAppInfo {
                    package_name: "com.example.stub".to_string(),
                    label: "Stub".to_string(),
                }])
            }
            fn open_settings(&self, _target: SettingsTarget) -> anyhow::Result<()> {
                Ok(())
            }
            fn inspect_ui(
                &self,
                _query: Option<&str>,
                _max_nodes: usize,
            ) -> anyhow::Result<UiTreeSnapshot> {
                Ok(UiTreeSnapshot {
                    snapshot_id: 1,
                    package_name: Some("com.example.stub".to_string()),
                    window_count: 1,
                    total_nodes: 0,
                    truncated: false,
                    nodes: vec![],
                })
            }
            fn click_node(&self, target: &ClickNodeTarget) -> anyhow::Result<ClickNodeResult> {
                Ok(ClickNodeResult {
                    method: "accessibility_action".to_string(),
                    node_id: target.node_id,
                    label: target.query.clone(),
                    center_x: 0.5,
                    center_y: 0.5,
                })
            }
        }

        struct StubSystem;
        impl SystemControlPort for StubSystem {
            fn get_brightness(&self) -> anyhow::Result<BrightnessInfo> {
                Ok(BrightnessInfo {
                    percent: 55,
                    backend: "stub".to_string(),
                })
            }
            fn set_brightness(&self, percent: u8) -> anyhow::Result<BrightnessInfo> {
                Ok(BrightnessInfo {
                    percent,
                    backend: "stub".to_string(),
                })
            }
            fn get_volume(&self) -> anyhow::Result<VolumeInfo> {
                Ok(VolumeInfo {
                    percent: 40,
                    muted: false,
                    backend: "stub".to_string(),
                })
            }
            fn set_volume(&self, percent: u8) -> anyhow::Result<VolumeInfo> {
                Ok(VolumeInfo {
                    percent,
                    muted: false,
                    backend: "stub".to_string(),
                })
            }
            fn set_mute(&self, muted: Option<bool>) -> anyhow::Result<VolumeInfo> {
                Ok(VolumeInfo {
                    percent: 40,
                    muted: muted.unwrap_or(true),
                    backend: "stub".to_string(),
                })
            }
            fn media_action(&self, _action: MediaAction) -> anyhow::Result<()> {
                Ok(())
            }
            fn get_system_status(&self) -> anyhow::Result<SystemStatus> {
                Ok(SystemStatus {
                    os: "android".to_string(),
                    desktop: None,
                    brightness: Some(self.get_brightness()?),
                    volume: Some(self.get_volume()?),
                    battery: Some(BatteryInfo {
                        percent: 90,
                        status: "Charging".to_string(),
                    }),
                    connectivity: Some(ConnectivityInfo {
                        wifi_enabled: Some(true),
                        wifi_ssid: Some("StubWifi".to_string()),
                        bluetooth_enabled: Some(true),
                        mobile_data_enabled: Some(false),
                        airplane_mode: Some(false),
                    }),
                })
            }
        }

        let cfg = BuiltinToolsConfig {
            enabled_tools: ToolEnableConfig {
                web_search: false,
                type_text: false,
                set_avatar_state: false,
                press_hotkey: false,
                clipboard: false,
                wait: false,
                click_screen: false,
                scroll_screen: false,
                drag_screen: false,
                system_control: true,
                device_control: true,
            },
            ..Default::default()
        };

        let bundle = build_builtin_tools_with_ports(
            &cfg,
            PlatformToolPorts {
                snapshot: Some(Arc::new(StubSnapshot)),
                system_control: Some(Arc::new(StubSystem)),
                device_control: Some(Arc::new(StubDevice)),
                ..Default::default()
            },
        )
        .unwrap();

        assert_eq!(
            bundle.registry.names(),
            vec![DEVICE_CONTROL_TOOL_NAME, SYSTEM_CONTROL_TOOL_NAME]
        );

        let dev_out = bundle
            .registry
            .execute(&gemini_live::protocol::FunctionCall {
                id: Some("call-1".to_string()),
                name: DEVICE_CONTROL_TOOL_NAME.to_string(),
                args: json!({ "action": "list_apps" }),
            })
            .await;
        assert!(!dev_out.failed);
        assert_eq!(dev_out.response["count"], 1);

        let sys_out = bundle
            .registry
            .execute(&gemini_live::protocol::FunctionCall {
                id: Some("call-2".to_string()),
                name: SYSTEM_CONTROL_TOOL_NAME.to_string(),
                args: json!({ "action": "get_status" }),
            })
            .await;
        assert!(!sys_out.failed);
        assert_eq!(sys_out.response["status"]["os"], "android");
        assert_eq!(
            sys_out.response["status"]["connectivity"]["wifi_ssid"],
            "StubWifi"
        );
    }

    #[tokio::test]
    async fn build_builtin_tools_with_ports_uses_injected_grounder_without_http_vlm() {
        use std::sync::Mutex;

        use platform_ports::{
            ClipboardPort, KeyCombo, KeyboardPort, MouseButton, NormalizedPoint, PasteShortcut,
            PointerPort, ScreenSnapshot, ScreenSnapshotPort, ScrollDirection, TextTyper,
            TypeTextResult,
        };
        use live_session::tool::BoxFuture;
        use serde_json::json;

        struct StubGrounder {
            seen_targets: Mutex<Vec<String>>,
        }
        impl ScreenGrounder for StubGrounder {
            fn locate<'a>(
                &'a self,
                target: &'a str,
                _context: Option<&'a str>,
                _snapshot: &'a ScreenSnapshot,
            ) -> BoxFuture<'a, anyhow::Result<GroundingResult>> {
                self.seen_targets.lock().unwrap().push(target.to_string());
                Box::pin(async move {
                    Ok(GroundingResult {
                        found: true,
                        point: Some(GroundingPoint { x: 0.4, y: 0.6 }),
                        reason: Some("stub grounder".to_string()),
                    })
                })
            }
        }

        struct NoopPointer {
            clicks: Mutex<Vec<(f64, f64)>>,
        }
        impl PointerPort for NoopPointer {
            fn click(&self, point: NormalizedPoint, _button: MouseButton, _double_click: bool) -> anyhow::Result<()> {
                self.clicks.lock().unwrap().push((point.x, point.y));
                Ok(())
            }
            fn scroll(&self, _point: Option<NormalizedPoint>, _direction: ScrollDirection, _ticks: u32) -> anyhow::Result<()> {
                Ok(())
            }
            fn drag(&self, _from: NormalizedPoint, _to: NormalizedPoint, _button: MouseButton) -> anyhow::Result<()> {
                Ok(())
            }
        }

        struct StubSnapshot;
        impl ScreenSnapshotPort for StubSnapshot {
            fn capture_snapshot(&self, _max_dimension: u32, _jpeg_quality: u8) -> anyhow::Result<ScreenSnapshot> {
                Ok(ScreenSnapshot {
                    mime_type: "image/jpeg",
                    data: b"fake-jpg".as_slice().into(),
                    width: 100,
                    height: 200,
                    source_width: 100,
                    source_height: 200,
                })
            }
        }

        struct NoopIo;
        impl TextTyper for NoopIo {
            fn type_text(&self, text: &str, _paste_shortcut: PasteShortcut) -> anyhow::Result<TypeTextResult> {
                Ok(TypeTextResult { chars_typed: text.chars().count() })
            }
        }
        impl KeyboardPort for NoopIo {
            fn press_combo(&self, _combo: &KeyCombo) -> anyhow::Result<()> {
                Ok(())
            }
        }
        impl ClipboardPort for NoopIo {
            fn get_text(&self) -> anyhow::Result<Option<String>> {
                Ok(None)
            }
            fn set_text(&self, _text: &str) -> anyhow::Result<()> {
                Ok(())
            }
            fn clear(&self) -> anyhow::Result<()> {
                Ok(())
            }
        }

        let grounder = Arc::new(StubGrounder {
            seen_targets: Mutex::new(Vec::new()),
        });
        let pointer = Arc::new(NoopPointer {
            clicks: Mutex::new(Vec::new()),
        });
        let io = Arc::new(NoopIo);

        let cfg = BuiltinToolsConfig {
            vlm: None,
            enabled_tools: ToolEnableConfig {
                web_search: false,
                type_text: false,
                set_avatar_state: false,
                press_hotkey: false,
                clipboard: false,
                wait: false,
                click_screen: true,
                scroll_screen: true,
                drag_screen: true,
                system_control: false,
                device_control: false,
            },
            ..Default::default()
        };

        let bundle = build_builtin_tools_with_ports(
            &cfg,
            PlatformToolPorts {
                typer: Some(Arc::clone(&io) as Arc<dyn TextTyper>),
                keyboard: Some(Arc::clone(&io) as Arc<dyn KeyboardPort>),
                clipboard: Some(io as Arc<dyn ClipboardPort>),
                pointer: Some(Arc::clone(&pointer) as Arc<dyn PointerPort>),
                snapshot: Some(Arc::new(StubSnapshot)),
                system_control: None,
                device_control: None,
                grounder: Some(Arc::clone(&grounder) as Arc<dyn ScreenGrounder>),
            },
        )
        .unwrap();

        assert_eq!(
            bundle.registry.names(),
            vec![
                CLICK_SCREEN_TOOL_NAME,
                SCROLL_SCREEN_TOOL_NAME,
                DRAG_SCREEN_TOOL_NAME,
            ]
        );

        let out = bundle
            .registry
            .execute(&gemini_live::protocol::FunctionCall {
                id: Some("call-click".to_string()),
                name: CLICK_SCREEN_TOOL_NAME.to_string(),
                args: json!({ "target": "Save button" }),
            })
            .await;
        assert!(!out.failed);
        assert_eq!(grounder.seen_targets.lock().unwrap().as_slice(), ["Save button"]);
        assert_eq!(pointer.clicks.lock().unwrap().as_slice(), [(0.4, 0.6)]);
    }
}
