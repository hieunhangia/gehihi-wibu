pub mod avatar_state;
pub mod click_screen;
pub mod clipboard;
pub mod drag_screen;
pub mod file_ops;
pub mod grounding;
pub mod open_target;
pub mod policy;
pub mod press_hotkey;
pub mod run_shell;
pub mod scroll_screen;
pub mod system_control;
pub mod type_text;
pub mod verification;
pub mod wait;
pub mod web_search;
pub mod window_control;

use std::sync::Arc;

use anyhow::Result;
use avatar_core::AvatarStateCommand;
use live_session::ToolRegistry;
use tavily_client::TavilyClient;
use tokio::sync::broadcast;

pub use avatar_state::{SET_AVATAR_STATE_TOOL_NAME, SetAvatarStateTool};
pub use click_screen::{CLICK_SCREEN_TOOL_NAME, ClickScreenTool};
pub use clipboard::{CLIPBOARD_TOOL_NAME, ClipboardTool};
pub use drag_screen::{DRAG_SCREEN_TOOL_NAME, DragScreenTool};
pub use file_ops::{FILE_OPS_TOOL_NAME, FileOpsTool};
pub use grounding::{ScreenGrounder, VlmScreenGrounder};
pub use open_target::{OPEN_TARGET_TOOL_NAME, OpenTargetTool};
pub use policy::{DesktopPolicyConfig, DesktopToolPolicy};
pub use press_hotkey::{PRESS_HOTKEY_TOOL_NAME, PressHotkeyTool};
pub use run_shell::{RUN_SHELL_TOOL_NAME, RunShellTool};
pub use scroll_screen::{SCROLL_SCREEN_TOOL_NAME, ScrollScreenTool};
pub use system_control::{SYSTEM_CONTROL_TOOL_NAME, SystemControlTool};
pub use type_text::{TYPE_TEXT_BUSY_STATUS_TEXT, TYPE_TEXT_TOOL_NAME, TypeTextTool};
pub use wait::{WAIT_TOOL_NAME, WaitTool};
pub use web_search::{WEB_SEARCH_TOOL_NAME, WebSearchTool};
pub use window_control::{WINDOW_CONTROL_TOOL_NAME, WindowControlTool};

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
    pub open_target: bool,
    pub window_control: bool,
    pub system_control: bool,
    pub run_shell: bool,
    pub file_ops: bool,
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
            open_target: true,
            window_control: true,
            system_control: true,
            run_shell: true,
            file_ops: true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct BuiltinToolsConfig {
    pub tavily_api_key: Option<String>,
    pub tavily_api_url: String,
    pub available_animation_clips: Vec<String>,
    pub vlm: Option<vlm_client::VlmClientConfig>,
    pub enabled_tools: ToolEnableConfig,
    pub self_window_region: Option<desktop_io::control::SelfWindowRegion>,
}

impl Default for BuiltinToolsConfig {
    fn default() -> Self {
        Self {
            tavily_api_key: None,
            tavily_api_url: tavily_client::DEFAULT_TAVILY_API_URL.to_string(),
            available_animation_clips: Vec::new(),
            vlm: None,
            enabled_tools: ToolEnableConfig::default(),
            self_window_region: None,
        }
    }
}

const SELF_CLICK_GUARD_PAD: f64 = 0.008;

/// Pointer adapter wrapper that refuses pointer actions targeting the assistant's own HUD window.
struct SelfClickGuardedPointer {
    inner: Arc<dyn desktop_io::control::PointerPort>,
    region: desktop_io::control::SelfWindowRegion,
}

impl SelfClickGuardedPointer {
    fn check_point(&self, point: desktop_io::control::NormalizedPoint) -> Result<()> {
        let guard = self.region.read().unwrap_or_else(|e| e.into_inner());
        if let Some(rect) = *guard
            && rect.contains_with_padding(point, SELF_CLICK_GUARD_PAD)
        {
            anyhow::bail!("Blocked pointer action inside assistant's own HUD window.");
        }
        Ok(())
    }
}

impl desktop_io::control::PointerPort for SelfClickGuardedPointer {
    fn click(
        &self,
        point: desktop_io::control::NormalizedPoint,
        button: desktop_io::control::MouseButton,
        double_click: bool,
    ) -> Result<()> {
        self.check_point(point)?;
        self.inner.click(point, button, double_click)
    }

    fn scroll(
        &self,
        point: Option<desktop_io::control::NormalizedPoint>,
        direction: desktop_io::control::ScrollDirection,
        ticks: u32,
    ) -> Result<()> {
        if let Some(pt) = point {
            self.check_point(pt)?;
        }
        self.inner.scroll(point, direction, ticks)
    }

    fn drag(
        &self,
        from: desktop_io::control::NormalizedPoint,
        to: desktop_io::control::NormalizedPoint,
        button: desktop_io::control::MouseButton,
    ) -> Result<()> {
        self.check_point(from)?;
        self.check_point(to)?;
        self.inner.drag(from, to, button)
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

/// Build a `ToolRegistry` populated with all enabled built-in desktop agent tools.
pub fn build_builtin_tools(config: &BuiltinToolsConfig) -> Result<BuiltinToolBundle> {
    let vlm_grounder: Option<Arc<dyn ScreenGrounder>> = match &config.vlm {
        Some(vlm_cfg) => {
            let client = vlm_client::VlmClient::new(vlm_cfg.clone())?;
            Some(Arc::new(VlmScreenGrounder::new(client)))
        }
        None => None,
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
    let needs_control = config.enabled_tools.type_text
        || config.enabled_tools.press_hotkey
        || config.enabled_tools.clipboard
        || has_click
        || has_scroll
        || has_drag
        || config.enabled_tools.open_target
        || config.enabled_tools.window_control;
    if needs_control {
        let control_ports = desktop_io::control::create_platform_control_ports();
        let guarded_pointer: Arc<dyn desktop_io::control::PointerPort> =
            match &config.self_window_region {
                Some(region) => Arc::new(SelfClickGuardedPointer {
                    inner: Arc::clone(&control_ports.pointer),
                    region: Arc::clone(region),
                }),
                None => Arc::clone(&control_ports.pointer),
            };

        if config.enabled_tools.type_text {
            registry.register(
                TypeTextTool::with_exec_lock(
                    Arc::clone(&control_ports.typer),
                    Arc::clone(&input_lock),
                )
                .with_snapshot(Arc::clone(&control_ports.snapshot)),
            )?;
        }
        if config.enabled_tools.press_hotkey {
            registry.register(
                PressHotkeyTool::with_exec_lock(
                    Arc::clone(&control_ports.keyboard),
                    Arc::clone(&input_lock),
                )
                .with_snapshot(Arc::clone(&control_ports.snapshot)),
            )?;
        }
        if config.enabled_tools.clipboard {
            registry.register(ClipboardTool::with_exec_lock(
                Arc::clone(&control_ports.clipboard),
                Arc::clone(&input_lock),
            ))?;
        }
        if has_click && let Some(grounder) = vlm_grounder.as_ref() {
            registry.register(ClickScreenTool::with_exec_lock(
                Arc::clone(grounder),
                Arc::clone(&control_ports.snapshot),
                Arc::clone(&guarded_pointer),
                Arc::clone(&input_lock),
            ))?;
        }
        if has_scroll {
            registry.register(ScrollScreenTool::with_exec_lock(
                vlm_grounder.clone(),
                Arc::clone(&control_ports.snapshot),
                Arc::clone(&guarded_pointer),
                Arc::clone(&input_lock),
            ))?;
        }
        if has_drag && let Some(grounder) = vlm_grounder.as_ref() {
            registry.register(DragScreenTool::with_exec_lock(
                Arc::clone(grounder),
                Arc::clone(&control_ports.snapshot),
                Arc::clone(&guarded_pointer),
                Arc::clone(&input_lock),
            ))?;
        }
        if config.enabled_tools.open_target {
            registry.register(
                OpenTargetTool::platform_default()
                    .with_exec_lock(Arc::clone(&input_lock))
                    .with_snapshot(Arc::clone(&control_ports.snapshot)),
            )?;
        }
        if config.enabled_tools.window_control {
            registry.register(
                WindowControlTool::platform_default()
                    .with_exec_lock(Arc::clone(&input_lock))
                    .with_snapshot(Arc::clone(&control_ports.snapshot)),
            )?;
        }
    }
    if config.enabled_tools.system_control {
        registry.register(SystemControlTool::platform_default())?;
    }
    if config.enabled_tools.run_shell {
        registry.register(RunShellTool::new())?;
    }
    if config.enabled_tools.file_ops {
        registry.register(FileOpsTool::new())?;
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
        assert_eq!(without_search.registry.len(), 11);
        assert!(without_search.registry.contains(TYPE_TEXT_TOOL_NAME));
        assert!(without_search.registry.contains(PRESS_HOTKEY_TOOL_NAME));
        assert!(without_search.registry.contains(CLIPBOARD_TOOL_NAME));
        assert!(without_search.registry.contains(SCROLL_SCREEN_TOOL_NAME));
        assert!(without_search.registry.contains(OPEN_TARGET_TOOL_NAME));
        assert!(without_search.registry.contains(WINDOW_CONTROL_TOOL_NAME));
        assert!(without_search.registry.contains(SYSTEM_CONTROL_TOOL_NAME));
        assert!(without_search.registry.contains(RUN_SHELL_TOOL_NAME));
        assert!(without_search.registry.contains(FILE_OPS_TOOL_NAME));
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
                OPEN_TARGET_TOOL_NAME,
                WINDOW_CONTROL_TOOL_NAME,
                SYSTEM_CONTROL_TOOL_NAME,
                RUN_SHELL_TOOL_NAME,
                FILE_OPS_TOOL_NAME,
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
        assert_eq!(with_search.registry.len(), 12);
        assert!(with_search.registry.contains(WEB_SEARCH_TOOL_NAME));
        assert!(with_search.registry.contains(TYPE_TEXT_TOOL_NAME));
        assert!(with_search.registry.contains(PRESS_HOTKEY_TOOL_NAME));
        assert!(with_search.registry.contains(CLIPBOARD_TOOL_NAME));
        assert!(with_search.registry.contains(SCROLL_SCREEN_TOOL_NAME));
        assert!(with_search.registry.contains(OPEN_TARGET_TOOL_NAME));
        assert!(with_search.registry.contains(WINDOW_CONTROL_TOOL_NAME));
        assert!(with_search.registry.contains(SYSTEM_CONTROL_TOOL_NAME));
        assert!(with_search.registry.contains(RUN_SHELL_TOOL_NAME));
        assert!(with_search.registry.contains(FILE_OPS_TOOL_NAME));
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
                OPEN_TARGET_TOOL_NAME,
                WINDOW_CONTROL_TOOL_NAME,
                SYSTEM_CONTROL_TOOL_NAME,
                RUN_SHELL_TOOL_NAME,
                FILE_OPS_TOOL_NAME,
                WAIT_TOOL_NAME,
                SET_AVATAR_STATE_TOOL_NAME,
            ]
        );
    }

    #[test]
    fn prompt_includes_web_search_instruction_when_registered() {
        let now = Local.with_ymd_and_hms(2026, 12, 14, 11, 15, 0).unwrap();

        let empty_tools = ToolRegistry::new();
        let without_tool = build_effective_system_instruction(&empty_tools, now, true, true);
        assert!(!without_tool.contains("web_search"));

        let mut with_tools = ToolRegistry::new();
        let client = TavilyClient::new("tvly-key", "https://api.tavily.com/search").unwrap();
        with_tools.register(WebSearchTool::new(client)).unwrap();

        let with_tool = build_effective_system_instruction(&with_tools, now, true, true);
        assert!(with_tool.contains("web_search"));
    }

    #[test]
    fn prompt_includes_type_text_guidance_when_registered() {
        let now = Local.with_ymd_and_hms(2026, 12, 14, 11, 15, 0).unwrap();

        let empty_tools = ToolRegistry::new();
        let without_type_text = build_effective_system_instruction(&empty_tools, now, true, true);
        assert!(!without_type_text.contains(TYPE_TEXT_TOOL_NAME));

        let mut with_tools = ToolRegistry::new();
        with_tools.register(TypeTextTool::platform_default()).unwrap();

        let with_type_text = build_effective_system_instruction(&with_tools, now, true, true);
        assert!(with_type_text.contains(TYPE_TEXT_TOOL_NAME));
        assert!(with_type_text.contains("intermediate step"));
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
        assert!(cfg.open_target);
        assert!(cfg.window_control);
        assert!(cfg.system_control);
        assert!(cfg.run_shell);
        assert!(cfg.file_ops);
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
                open_target: false,
                window_control: false,
                system_control: false,
                run_shell: false,
                file_ops: false,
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
        assert!(!bundle.registry.contains(OPEN_TARGET_TOOL_NAME));
        assert!(!bundle.registry.contains(WINDOW_CONTROL_TOOL_NAME));
        assert!(!bundle.registry.contains(SYSTEM_CONTROL_TOOL_NAME));
        assert!(!bundle.registry.contains(RUN_SHELL_TOOL_NAME));
        assert!(!bundle.registry.contains(FILE_OPS_TOOL_NAME));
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
                OPEN_TARGET_TOOL_NAME,
                WINDOW_CONTROL_TOOL_NAME,
                SYSTEM_CONTROL_TOOL_NAME,
                RUN_SHELL_TOOL_NAME,
                FILE_OPS_TOOL_NAME,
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
                open_target: false,
                window_control: false,
                system_control: false,
                run_shell: false,
                file_ops: false,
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
                OPEN_TARGET_TOOL_NAME,
                WINDOW_CONTROL_TOOL_NAME,
                SYSTEM_CONTROL_TOOL_NAME,
                RUN_SHELL_TOOL_NAME,
                FILE_OPS_TOOL_NAME,
            ]
        );
    }

    #[test]
    fn build_builtin_tools_registers_vlm_pointer_tools_when_configured() {
        let vlm_cfg = vlm_client::VlmClientConfig {
            profile: vlm_client::GroundingProfile::Holo2_4b,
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
                OPEN_TARGET_TOOL_NAME,
                WINDOW_CONTROL_TOOL_NAME,
                SYSTEM_CONTROL_TOOL_NAME,
                RUN_SHELL_TOOL_NAME,
                FILE_OPS_TOOL_NAME,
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
                profile: vlm_client::GroundingProfile::Holo2_4b,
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
    fn build_builtin_tools_opt_in_shell_and_file_ops() {
        let default_bundle = build_builtin_tools(&BuiltinToolsConfig::default()).unwrap();
        assert!(default_bundle.registry.contains(RUN_SHELL_TOOL_NAME));
        assert!(default_bundle.registry.contains(FILE_OPS_TOOL_NAME));

        let disabled_bundle = build_builtin_tools(&BuiltinToolsConfig {
            enabled_tools: ToolEnableConfig {
                run_shell: false,
                file_ops: false,
                ..Default::default()
            },
            ..Default::default()
        })
        .unwrap();
        assert!(!disabled_bundle.registry.contains(RUN_SHELL_TOOL_NAME));
        assert!(!disabled_bundle.registry.contains(FILE_OPS_TOOL_NAME));
    }

    #[test]
    fn self_click_guarded_pointer_blocks_hud_rect_and_allows_outside() {
        use desktop_io::control::{
            MouseButton, NormalizedPoint, NormalizedRect, PointerPort, ScrollDirection,
            new_self_window_region,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct CountingPointer(AtomicUsize);
        impl PointerPort for CountingPointer {
            fn click(&self, _: NormalizedPoint, _: MouseButton, _: bool) -> Result<()> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
            fn scroll(&self, _: Option<NormalizedPoint>, _: ScrollDirection, _: u32) -> Result<()> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
            fn drag(&self, _: NormalizedPoint, _: NormalizedPoint, _: MouseButton) -> Result<()> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        }

        let region = new_self_window_region();
        *region.write().unwrap() = Some(NormalizedRect {
            x: 0.8,
            y: 0.7,
            width: 0.2,
            height: 0.3,
        });
        let inner = Arc::new(CountingPointer(AtomicUsize::new(0)));
        let guarded = SelfClickGuardedPointer {
            inner: Arc::clone(&inner) as Arc<dyn PointerPort>,
            region,
        };

        let inside = NormalizedPoint::new(0.9, 0.85).unwrap();
        let outside = NormalizedPoint::new(0.2, 0.2).unwrap();
        assert!(guarded.click(inside, MouseButton::Left, false).is_err());
        assert!(guarded.drag(outside, inside, MouseButton::Left).is_err());
        assert!(guarded.scroll(Some(inside), ScrollDirection::Down, 2).is_err());
        assert_eq!(inner.0.load(Ordering::SeqCst), 0);

        guarded.click(outside, MouseButton::Left, false).unwrap();
        guarded.scroll(None, ScrollDirection::Down, 2).unwrap();
        assert_eq!(inner.0.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn all_registered_builtin_tools_are_non_blocking_with_expected_scheduling() {
        let vlm_cfg = vlm_client::VlmClientConfig {
            profile: vlm_client::GroundingProfile::Holo2_4b,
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

        let decls = bundle.registry.declarations();
        assert_eq!(decls.len(), 14);
        for decl in &decls {
            let wire = serde_json::to_value(decl).unwrap();
            assert_eq!(
                wire["behavior"], "NON_BLOCKING",
                "expected tool '{}' to serialize as NON_BLOCKING",
                decl.name
            );
            let expected_scheduling = if decl.name == SET_AVATAR_STATE_TOOL_NAME {
                Some(FunctionResponseScheduling::Silent)
            } else {
                Some(FunctionResponseScheduling::WhenIdle)
            };
            assert_eq!(
                bundle.registry.resolve_scheduling(&decl.name, None),
                expected_scheduling,
                "unexpected scheduling for tool '{}'",
                decl.name
            );
        }
    }
}
