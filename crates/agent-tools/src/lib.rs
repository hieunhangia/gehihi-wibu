#[cfg(feature = "avatar")]
pub mod avatar_state;
pub mod click_screen;
pub mod clipboard;
pub mod drag_screen;
pub mod grounding;
pub mod scroll_screen;
pub mod system_control;
pub mod type_text;
pub mod verification;
pub mod visual_diff;
pub mod wait;
pub mod web_search;

use std::sync::Arc;

use anyhow::{Result, bail};
use live_session::ToolRegistry;
use platform_ports::{
    ClipboardPort, PointerPort, ScreenSnapshotPort, SystemControlPort, TextTyper,
};
use tavily_client::TavilyClient;

pub use click_screen::{CLICK_SCREEN_TOOL_NAME, ClickScreenTool};
pub use clipboard::{CLIPBOARD_TOOL_NAME, ClipboardTool};
pub use drag_screen::{DRAG_SCREEN_TOOL_NAME, DragScreenTool};
pub use grounding::{GroundingPoint, GroundingResult, ScreenGrounder, VlmScreenGrounder};
pub use scroll_screen::{SCROLL_SCREEN_TOOL_NAME, ScrollScreenTool};
pub use system_control::{SYSTEM_CONTROL_TOOL_NAME, SystemControlTool};
pub use type_text::{TYPE_TEXT_BUSY_STATUS_TEXT, TYPE_TEXT_TOOL_NAME, TypeTextTool};
pub use wait::{WAIT_TOOL_NAME, WaitTool};
pub use web_search::{WEB_SEARCH_TOOL_NAME, WebSearchTool};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommonToolEnableConfig {
    pub web_search: bool,
    pub type_text: bool,
    pub clipboard: bool,
    pub wait: bool,
    pub click_screen: bool,
    pub scroll_screen: bool,
    pub drag_screen: bool,
    pub system_control: bool,
}

impl Default for CommonToolEnableConfig {
    fn default() -> Self {
        Self {
            web_search: true,
            type_text: true,
            clipboard: true,
            wait: true,
            click_screen: true,
            scroll_screen: true,
            drag_screen: true,
            system_control: true,
        }
    }
}

#[derive(Clone, Default)]
pub struct CommonToolPorts {
    pub typer: Option<Arc<dyn TextTyper>>,
    pub clipboard: Option<Arc<dyn ClipboardPort>>,
    pub pointer: Option<Arc<dyn PointerPort>>,
    pub snapshot: Option<Arc<dyn ScreenSnapshotPort>>,
    pub system_control: Option<Arc<dyn SystemControlPort>>,
    pub grounder: Option<Arc<dyn ScreenGrounder>>,
}

#[derive(Debug, Clone)]
pub struct CommonToolsConfig {
    pub tavily_api_key: Option<String>,
    pub tavily_api_url: String,
    pub vlm: Option<vlm_client::VlmClientConfig>,
    pub enabled_tools: CommonToolEnableConfig,
    pub include_desktop_paste_hints: bool,
}

impl Default for CommonToolsConfig {
    fn default() -> Self {
        Self {
            tavily_api_key: None,
            tavily_api_url: tavily_client::DEFAULT_TAVILY_API_URL.to_string(),
            vlm: None,
            enabled_tools: CommonToolEnableConfig::default(),
            include_desktop_paste_hints: true,
        }
    }
}

/// Register all enabled cross-platform common agent tools into `registry`.
pub fn register_common_tools(
    registry: &mut ToolRegistry,
    input_lock: Arc<tokio::sync::Mutex<()>>,
    config: &CommonToolsConfig,
    ports: &CommonToolPorts,
) -> Result<()> {
    let vlm_grounder: Option<Arc<dyn ScreenGrounder>> = match &ports.grounder {
        Some(grounder) => Some(Arc::clone(grounder)),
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

    if config.enabled_tools.web_search
        && let Some(api_key) = config.tavily_api_key.as_deref()
    {
        let client = TavilyClient::new(api_key, &config.tavily_api_url)?;
        registry.register(WebSearchTool::new(client))?;
    }

    if config.enabled_tools.type_text {
        let Some(typer) = ports.typer.clone() else {
            bail!("type_text tool requires a TextTyper port");
        };
        let mut tool = TypeTextTool::with_exec_lock(typer, Arc::clone(&input_lock))
            .with_paste_shortcut_hints(config.include_desktop_paste_hints);
        if let Some(snapshot) = ports.snapshot.clone() {
            tool = tool.with_snapshot(snapshot);
        }
        registry.register(tool)?;
    }

    if config.enabled_tools.clipboard {
        let Some(clipboard) = ports.clipboard.clone() else {
            bail!("clipboard tool requires a ClipboardPort");
        };
        registry.register(ClipboardTool::with_exec_lock(
            clipboard,
            Arc::clone(&input_lock),
        ))?;
    }

    if has_click && let Some(grounder) = vlm_grounder.as_ref() {
        let Some(snapshot) = ports.snapshot.clone() else {
            bail!("click_screen tool requires a ScreenSnapshotPort");
        };
        let Some(pointer) = ports.pointer.clone() else {
            bail!("click_screen tool requires a PointerPort");
        };
        registry.register(ClickScreenTool::with_exec_lock(
            Arc::clone(grounder),
            snapshot,
            pointer,
            Arc::clone(&input_lock),
        ))?;
    }

    if has_scroll {
        let Some(snapshot) = ports.snapshot.clone() else {
            bail!("scroll_screen tool requires a ScreenSnapshotPort");
        };
        let Some(pointer) = ports.pointer.clone() else {
            bail!("scroll_screen tool requires a PointerPort");
        };
        registry.register(ScrollScreenTool::with_exec_lock(
            vlm_grounder.clone(),
            snapshot,
            pointer,
            Arc::clone(&input_lock),
        ))?;
    }

    if has_drag && let Some(grounder) = vlm_grounder.as_ref() {
        let Some(snapshot) = ports.snapshot.clone() else {
            bail!("drag_screen tool requires a ScreenSnapshotPort");
        };
        let Some(pointer) = ports.pointer.clone() else {
            bail!("drag_screen tool requires a PointerPort");
        };
        registry.register(DragScreenTool::with_exec_lock(
            Arc::clone(grounder),
            snapshot,
            pointer,
            Arc::clone(&input_lock),
        ))?;
    }

    if config.enabled_tools.system_control {
        let Some(sys_port) = ports.system_control.clone() else {
            bail!("system_control tool requires a SystemControlPort");
        };
        registry.register(SystemControlTool::new(sys_port))?;
    }

    if config.enabled_tools.wait {
        registry.register(WaitTool::new().with_exec_lock(Arc::clone(&input_lock)))?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use chrono::{Local, TimeZone};
    use live_session::build_effective_system_instruction;
    use live_session::tool::BoxFuture;
    use platform_ports::{
        BatteryInfo, BrightnessInfo, ConnectivityInfo, MediaAction, MouseButton, NormalizedPoint,
        PasteShortcut, ScreenSnapshot, ScrollDirection, SystemStatus, TypeTextResult, VolumeInfo,
    };
    use serde_json::json;

    use super::*;

    struct StubTyper;
    impl TextTyper for StubTyper {
        fn type_text(
            &self,
            text: &str,
            _paste_shortcut: PasteShortcut,
        ) -> anyhow::Result<TypeTextResult> {
            Ok(TypeTextResult {
                chars_typed: text.chars().count(),
            })
        }
    }

    struct StubClipboard;
    impl ClipboardPort for StubClipboard {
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

    struct StubPointer {
        clicks: Mutex<Vec<(f64, f64)>>,
    }
    impl StubPointer {
        fn new() -> Self {
            Self {
                clicks: Mutex::new(Vec::new()),
            }
        }
    }
    impl PointerPort for StubPointer {
        fn click(
            &self,
            point: NormalizedPoint,
            _button: MouseButton,
            _double_click: bool,
        ) -> anyhow::Result<()> {
            self.clicks.lock().unwrap().push((point.x, point.y));
            Ok(())
        }
        fn scroll(
            &self,
            _point: Option<NormalizedPoint>,
            _direction: ScrollDirection,
            _ticks: u32,
        ) -> anyhow::Result<()> {
            Ok(())
        }
        fn drag(
            &self,
            _from: NormalizedPoint,
            _to: NormalizedPoint,
            _button: MouseButton,
        ) -> anyhow::Result<()> {
            Ok(())
        }
    }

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
                os: "linux".to_string(),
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

    fn all_stub_ports() -> CommonToolPorts {
        CommonToolPorts {
            typer: Some(Arc::new(StubTyper)),
            clipboard: Some(Arc::new(StubClipboard)),
            pointer: Some(Arc::new(StubPointer::new())),
            snapshot: Some(Arc::new(StubSnapshot)),
            system_control: Some(Arc::new(StubSystem)),
            grounder: None,
        }
    }

    fn all_disabled() -> CommonToolEnableConfig {
        CommonToolEnableConfig {
            web_search: false,
            type_text: false,
            clipboard: false,
            wait: false,
            click_screen: false,
            scroll_screen: false,
            drag_screen: false,
            system_control: false,
        }
    }

    #[test]
    fn common_tool_enable_config_defaults_all_true() {
        let cfg = CommonToolEnableConfig::default();
        assert!(cfg.web_search);
        assert!(cfg.type_text);
        assert!(cfg.clipboard);
        assert!(cfg.wait);
        assert!(cfg.click_screen);
        assert!(cfg.scroll_screen);
        assert!(cfg.drag_screen);
        assert!(cfg.system_control);
    }

    #[test]
    fn register_common_tools_with_and_without_tavily_key() {
        let mut without_search = ToolRegistry::new();
        register_common_tools(
            &mut without_search,
            Arc::new(tokio::sync::Mutex::new(())),
            &CommonToolsConfig::default(),
            &all_stub_ports(),
        )
        .unwrap();
        assert_eq!(
            without_search.names(),
            vec![
                TYPE_TEXT_TOOL_NAME,
                CLIPBOARD_TOOL_NAME,
                SCROLL_SCREEN_TOOL_NAME,
                SYSTEM_CONTROL_TOOL_NAME,
                WAIT_TOOL_NAME,
            ]
        );

        let mut with_search = ToolRegistry::new();
        register_common_tools(
            &mut with_search,
            Arc::new(tokio::sync::Mutex::new(())),
            &CommonToolsConfig {
                tavily_api_key: Some("tvly-123".to_string()),
                ..Default::default()
            },
            &all_stub_ports(),
        )
        .unwrap();
        assert_eq!(
            with_search.names(),
            vec![
                WEB_SEARCH_TOOL_NAME,
                TYPE_TEXT_TOOL_NAME,
                CLIPBOARD_TOOL_NAME,
                SCROLL_SCREEN_TOOL_NAME,
                SYSTEM_CONTROL_TOOL_NAME,
                WAIT_TOOL_NAME,
            ]
        );
    }

    #[test]
    fn register_common_tools_respects_enable_flags_and_allows_type_text_without_snapshot() {
        let mut empty = ToolRegistry::new();
        register_common_tools(
            &mut empty,
            Arc::new(tokio::sync::Mutex::new(())),
            &CommonToolsConfig {
                tavily_api_key: Some("tvly-123".to_string()),
                enabled_tools: all_disabled(),
                ..Default::default()
            },
            &CommonToolPorts::default(),
        )
        .unwrap();
        assert!(empty.is_empty());

        let mut type_only = ToolRegistry::new();
        register_common_tools(
            &mut type_only,
            Arc::new(tokio::sync::Mutex::new(())),
            &CommonToolsConfig {
                enabled_tools: CommonToolEnableConfig {
                    type_text: true,
                    ..all_disabled()
                },
                ..Default::default()
            },
            &CommonToolPorts {
                typer: Some(Arc::new(StubTyper)),
                snapshot: None,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(type_only.names(), vec![TYPE_TEXT_TOOL_NAME]);
    }

    #[test]
    fn register_common_tools_skips_click_and_drag_without_grounder_even_without_pointer_or_snapshot()
    {
        let mut reg = ToolRegistry::new();
        register_common_tools(
            &mut reg,
            Arc::new(tokio::sync::Mutex::new(())),
            &CommonToolsConfig {
                vlm: None,
                enabled_tools: CommonToolEnableConfig {
                    click_screen: true,
                    drag_screen: true,
                    ..all_disabled()
                },
                ..Default::default()
            },
            &CommonToolPorts::default(),
        )
        .unwrap();
        assert!(reg.is_empty());
    }

    #[test]
    fn register_common_tools_registers_vlm_pointer_tools_with_http_vlm_config() {
        let vlm_cfg = vlm_client::VlmClientConfig {
            profile: vlm_client::GroundingProfile::Holo3_1,
            base_url: "http://127.0.0.1:8000/v1".to_string(),
            model: None,
            api_key: None,
            timeout: vlm_client::DEFAULT_VLM_TIMEOUT,
        };
        let mut reg = ToolRegistry::new();
        register_common_tools(
            &mut reg,
            Arc::new(tokio::sync::Mutex::new(())),
            &CommonToolsConfig {
                vlm: Some(vlm_cfg),
                ..Default::default()
            },
            &all_stub_ports(),
        )
        .unwrap();
        assert_eq!(
            reg.names(),
            vec![
                TYPE_TEXT_TOOL_NAME,
                CLIPBOARD_TOOL_NAME,
                CLICK_SCREEN_TOOL_NAME,
                SCROLL_SCREEN_TOOL_NAME,
                DRAG_SCREEN_TOOL_NAME,
                SYSTEM_CONTROL_TOOL_NAME,
                WAIT_TOOL_NAME,
            ]
        );
    }

    #[test]
    fn register_common_tools_rejects_invalid_vlm_config() {
        let mut reg = ToolRegistry::new();
        let err = register_common_tools(
            &mut reg,
            Arc::new(tokio::sync::Mutex::new(())),
            &CommonToolsConfig {
                vlm: Some(vlm_client::VlmClientConfig {
                    profile: vlm_client::GroundingProfile::Holo3_1,
                    base_url: "not-a-url".to_string(),
                    model: None,
                    api_key: None,
                    timeout: vlm_client::DEFAULT_VLM_TIMEOUT,
                }),
                ..Default::default()
            },
            &all_stub_ports(),
        );
        assert!(err.is_err());
    }

    #[test]
    fn register_common_tools_errors_on_missing_required_ports() {
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        let grounder = Arc::new(StubGrounder {
            seen_targets: Mutex::new(Vec::new()),
        }) as Arc<dyn ScreenGrounder>;

        // type_text missing typer
        let mut reg = ToolRegistry::new();
        let err = register_common_tools(
            &mut reg,
            Arc::clone(&lock),
            &CommonToolsConfig {
                enabled_tools: CommonToolEnableConfig {
                    type_text: true,
                    ..all_disabled()
                },
                ..Default::default()
            },
            &CommonToolPorts::default(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("type_text tool requires a TextTyper port"));

        // clipboard missing clipboard port
        let mut reg = ToolRegistry::new();
        let err = register_common_tools(
            &mut reg,
            Arc::clone(&lock),
            &CommonToolsConfig {
                enabled_tools: CommonToolEnableConfig {
                    clipboard: true,
                    ..all_disabled()
                },
                ..Default::default()
            },
            &CommonToolPorts::default(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("clipboard tool requires a ClipboardPort"));

        // system_control missing system_control port
        let mut reg = ToolRegistry::new();
        let err = register_common_tools(
            &mut reg,
            Arc::clone(&lock),
            &CommonToolsConfig {
                enabled_tools: CommonToolEnableConfig {
                    system_control: true,
                    ..all_disabled()
                },
                ..Default::default()
            },
            &CommonToolPorts::default(),
        )
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("system_control tool requires a SystemControlPort")
        );

        // click_screen with grounder missing snapshot
        let mut reg = ToolRegistry::new();
        let err = register_common_tools(
            &mut reg,
            Arc::clone(&lock),
            &CommonToolsConfig {
                enabled_tools: CommonToolEnableConfig {
                    click_screen: true,
                    ..all_disabled()
                },
                ..Default::default()
            },
            &CommonToolPorts {
                pointer: Some(Arc::new(StubPointer::new())),
                grounder: Some(Arc::clone(&grounder)),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("click_screen tool requires a ScreenSnapshotPort")
        );

        // click_screen with grounder missing pointer
        let mut reg = ToolRegistry::new();
        let err = register_common_tools(
            &mut reg,
            Arc::clone(&lock),
            &CommonToolsConfig {
                enabled_tools: CommonToolEnableConfig {
                    click_screen: true,
                    ..all_disabled()
                },
                ..Default::default()
            },
            &CommonToolPorts {
                snapshot: Some(Arc::new(StubSnapshot)),
                grounder: Some(Arc::clone(&grounder)),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("click_screen tool requires a PointerPort")
        );

        // scroll_screen missing snapshot
        let mut reg = ToolRegistry::new();
        let err = register_common_tools(
            &mut reg,
            Arc::clone(&lock),
            &CommonToolsConfig {
                enabled_tools: CommonToolEnableConfig {
                    scroll_screen: true,
                    ..all_disabled()
                },
                ..Default::default()
            },
            &CommonToolPorts {
                pointer: Some(Arc::new(StubPointer::new())),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("scroll_screen tool requires a ScreenSnapshotPort")
        );

        // scroll_screen missing pointer
        let mut reg = ToolRegistry::new();
        let err = register_common_tools(
            &mut reg,
            Arc::clone(&lock),
            &CommonToolsConfig {
                enabled_tools: CommonToolEnableConfig {
                    scroll_screen: true,
                    ..all_disabled()
                },
                ..Default::default()
            },
            &CommonToolPorts {
                snapshot: Some(Arc::new(StubSnapshot)),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("scroll_screen tool requires a PointerPort")
        );

        // drag_screen with grounder missing snapshot
        let mut reg = ToolRegistry::new();
        let err = register_common_tools(
            &mut reg,
            Arc::clone(&lock),
            &CommonToolsConfig {
                enabled_tools: CommonToolEnableConfig {
                    drag_screen: true,
                    ..all_disabled()
                },
                ..Default::default()
            },
            &CommonToolPorts {
                pointer: Some(Arc::new(StubPointer::new())),
                grounder: Some(Arc::clone(&grounder)),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("drag_screen tool requires a ScreenSnapshotPort")
        );

        // drag_screen with grounder missing pointer
        let mut reg = ToolRegistry::new();
        let err = register_common_tools(
            &mut reg,
            Arc::clone(&lock),
            &CommonToolsConfig {
                enabled_tools: CommonToolEnableConfig {
                    drag_screen: true,
                    ..all_disabled()
                },
                ..Default::default()
            },
            &CommonToolPorts {
                snapshot: Some(Arc::new(StubSnapshot)),
                grounder: Some(grounder),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("drag_screen tool requires a PointerPort")
        );
    }

    #[tokio::test]
    async fn register_common_tools_uses_injected_grounder_without_http_vlm() {
        let grounder = Arc::new(StubGrounder {
            seen_targets: Mutex::new(Vec::new()),
        });
        let pointer = Arc::new(StubPointer::new());

        let mut reg = ToolRegistry::new();
        register_common_tools(
            &mut reg,
            Arc::new(tokio::sync::Mutex::new(())),
            &CommonToolsConfig {
                vlm: None,
                enabled_tools: CommonToolEnableConfig {
                    click_screen: true,
                    scroll_screen: true,
                    drag_screen: true,
                    ..all_disabled()
                },
                ..Default::default()
            },
            &CommonToolPorts {
                pointer: Some(Arc::clone(&pointer) as Arc<dyn PointerPort>),
                snapshot: Some(Arc::new(StubSnapshot)),
                grounder: Some(Arc::clone(&grounder) as Arc<dyn ScreenGrounder>),
                ..Default::default()
            },
        )
        .unwrap();

        assert_eq!(
            reg.names(),
            vec![
                CLICK_SCREEN_TOOL_NAME,
                SCROLL_SCREEN_TOOL_NAME,
                DRAG_SCREEN_TOOL_NAME,
            ]
        );

        let out = reg
            .execute(&gemini_live::protocol::FunctionCall {
                id: Some("call-click".to_string()),
                name: CLICK_SCREEN_TOOL_NAME.to_string(),
                args: json!({ "target": "Save button" }),
            })
            .await;
        assert!(!out.failed);
        assert_eq!(
            grounder.seen_targets.lock().unwrap().as_slice(),
            ["Save button"]
        );
        assert_eq!(pointer.clicks.lock().unwrap().as_slice(), [(0.4, 0.6)]);
    }

    #[test]
    fn prompt_includes_web_search_and_type_text_guidance_when_registered() {
        let now = Local.with_ymd_and_hms(2026, 12, 14, 11, 15, 0).unwrap();

        let empty_tools = ToolRegistry::new();
        let without_tools =
            build_effective_system_instruction(&empty_tools, now, true, true, false);
        assert!(!without_tools.contains("web_search"));
        assert!(!without_tools.contains(TYPE_TEXT_TOOL_NAME));

        let mut with_tools = ToolRegistry::new();
        let client = TavilyClient::new("tvly-key", "https://api.tavily.com/search").unwrap();
        with_tools.register(WebSearchTool::new(client)).unwrap();
        with_tools
            .register(TypeTextTool::new(Arc::new(StubTyper)))
            .unwrap();

        let with_prompt = build_effective_system_instruction(&with_tools, now, true, true, false);
        assert!(with_prompt.contains("web_search"));
        assert!(with_prompt.contains(TYPE_TEXT_TOOL_NAME));
        assert!(with_prompt.contains("only when it helps fulfill the user's request"));
        assert!(with_prompt.contains("without asking for confirmation again"));
        assert!(with_prompt.contains("never include newlines/Enter"));
    }
}
