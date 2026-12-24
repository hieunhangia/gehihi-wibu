pub mod avatar_state;
pub mod policy;
pub mod press_hotkey;

use std::sync::Arc;

use agent_tools::{
    CommonToolEnableConfig, CommonToolPorts, CommonToolsConfig, register_common_tools,
};
use anyhow::Result;
use avatar_core::AvatarStateCommand;
use live_session::ToolRegistry;
use tokio::sync::broadcast;

pub use avatar_state::{SET_AVATAR_STATE_TOOL_NAME, SetAvatarStateTool};
pub use policy::DesktopToolPolicy;
pub use press_hotkey::{PRESS_HOTKEY_TOOL_NAME, PressHotkeyTool};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopToolEnableConfig {
    pub common: CommonToolEnableConfig,
    pub press_hotkey: bool,
    pub set_avatar_state: bool,
}

impl Default for DesktopToolEnableConfig {
    fn default() -> Self {
        Self {
            common: CommonToolEnableConfig::default(),
            press_hotkey: true,
            set_avatar_state: true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DesktopToolsConfig {
    pub common: CommonToolsConfig,
    pub press_hotkey: bool,
    pub set_avatar_state: bool,
    pub available_animation_clips: Vec<String>,
}

impl Default for DesktopToolsConfig {
    fn default() -> Self {
        Self {
            common: CommonToolsConfig::default(),
            press_hotkey: true,
            set_avatar_state: true,
            available_animation_clips: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct DesktopToolBundle {
    pub registry: ToolRegistry,
    pub avatar_state_tx: broadcast::Sender<AvatarStateCommand>,
}

impl DesktopToolBundle {
    pub fn subscribe_avatar_state(&self) -> broadcast::Receiver<AvatarStateCommand> {
        self.avatar_state_tx.subscribe()
    }
}

/// Build the desktop `ToolRegistry` containing all enabled common and desktop-only tools.
pub fn build_desktop_tools(config: &DesktopToolsConfig) -> Result<DesktopToolBundle> {
    let common_enabled = &config.common.enabled_tools;
    let needs_control_ports = common_enabled.type_text
        || common_enabled.clipboard
        || common_enabled.scroll_screen
        || config.press_hotkey
        || ((common_enabled.click_screen || common_enabled.drag_screen)
            && config.common.vlm.is_some());

    let control_ports =
        needs_control_ports.then(desktop_io::control::create_platform_control_ports);
    let system_control = common_enabled
        .system_control
        .then(desktop_io::control::create_platform_system_control);

    let ports = CommonToolPorts {
        typer: control_ports.as_ref().map(|p| Arc::clone(&p.typer)),
        clipboard: control_ports.as_ref().map(|p| Arc::clone(&p.clipboard)),
        pointer: control_ports.as_ref().map(|p| Arc::clone(&p.pointer)),
        snapshot: control_ports.as_ref().map(|p| Arc::clone(&p.snapshot)),
        system_control,
        grounder: None,
    };

    let mut registry = ToolRegistry::new();
    let input_lock = Arc::new(tokio::sync::Mutex::new(()));

    register_common_tools(
        &mut registry,
        Arc::clone(&input_lock),
        &config.common,
        &ports,
    )?;

    if config.press_hotkey {
        let ctrl = control_ports
            .as_ref()
            .expect("control ports initialized when press_hotkey is enabled");
        registry.register(
            PressHotkeyTool::with_exec_lock(Arc::clone(&ctrl.keyboard), Arc::clone(&input_lock))
                .with_snapshot(Arc::clone(&ctrl.snapshot)),
        )?;
    }

    let (avatar_state_tx, _avatar_rx) = broadcast::channel(32);
    if config.set_avatar_state {
        registry.register(SetAvatarStateTool::with_clips(
            avatar_state_tx.clone(),
            config.available_animation_clips.clone(),
        ))?;
    }

    tracing::info!(tools = ?registry.names(), "Registered desktop agent tools");

    Ok(DesktopToolBundle {
        registry,
        avatar_state_tx,
    })
}

#[cfg(test)]
mod tests {
    use agent_tools::{
        CLICK_SCREEN_TOOL_NAME, CLIPBOARD_TOOL_NAME, DRAG_SCREEN_TOOL_NAME,
        SCROLL_SCREEN_TOOL_NAME, SYSTEM_CONTROL_TOOL_NAME, TYPE_TEXT_TOOL_NAME, WAIT_TOOL_NAME,
        WEB_SEARCH_TOOL_NAME,
    };
    use gemini_live::protocol::{FunctionResponseScheduling, ThinkingLevel};

    use super::*;

    #[test]
    fn desktop_tool_enable_config_defaults_all_true() {
        let cfg = DesktopToolEnableConfig::default();
        assert!(cfg.common.web_search);
        assert!(cfg.common.type_text);
        assert!(cfg.common.clipboard);
        assert!(cfg.common.wait);
        assert!(cfg.common.click_screen);
        assert!(cfg.common.scroll_screen);
        assert!(cfg.common.drag_screen);
        assert!(cfg.common.system_control);
        assert!(cfg.press_hotkey);
        assert!(cfg.set_avatar_state);
    }

    #[test]
    fn build_desktop_tools_with_and_without_tavily_key() {
        let without_search = build_desktop_tools(&DesktopToolsConfig::default()).unwrap();
        assert_eq!(without_search.registry.len(), 7);
        assert!(without_search.registry.contains(TYPE_TEXT_TOOL_NAME));
        assert!(without_search.registry.contains(CLIPBOARD_TOOL_NAME));
        assert!(without_search.registry.contains(SCROLL_SCREEN_TOOL_NAME));
        assert!(without_search.registry.contains(SYSTEM_CONTROL_TOOL_NAME));
        assert!(!without_search.registry.contains(CLICK_SCREEN_TOOL_NAME));
        assert!(!without_search.registry.contains(DRAG_SCREEN_TOOL_NAME));
        assert!(without_search.registry.contains(WAIT_TOOL_NAME));
        assert!(without_search.registry.contains(PRESS_HOTKEY_TOOL_NAME));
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
                CLIPBOARD_TOOL_NAME,
                SCROLL_SCREEN_TOOL_NAME,
                SYSTEM_CONTROL_TOOL_NAME,
                WAIT_TOOL_NAME,
                PRESS_HOTKEY_TOOL_NAME,
                SET_AVATAR_STATE_TOOL_NAME,
            ]
        );

        let with_search = build_desktop_tools(&DesktopToolsConfig {
            common: CommonToolsConfig {
                tavily_api_key: Some("tvly-123".to_string()),
                ..Default::default()
            },
            ..Default::default()
        })
        .unwrap();
        assert_eq!(with_search.registry.len(), 8);
        assert_eq!(
            with_search.registry.names(),
            vec![
                WEB_SEARCH_TOOL_NAME,
                TYPE_TEXT_TOOL_NAME,
                CLIPBOARD_TOOL_NAME,
                SCROLL_SCREEN_TOOL_NAME,
                SYSTEM_CONTROL_TOOL_NAME,
                WAIT_TOOL_NAME,
                PRESS_HOTKEY_TOOL_NAME,
                SET_AVATAR_STATE_TOOL_NAME,
            ]
        );
    }

    #[test]
    fn build_desktop_tools_respects_enable_flags() {
        let cfg = DesktopToolsConfig {
            common: CommonToolsConfig {
                tavily_api_key: Some("tvly-123".to_string()),
                enabled_tools: CommonToolEnableConfig {
                    web_search: false,
                    type_text: false,
                    clipboard: false,
                    wait: false,
                    click_screen: false,
                    scroll_screen: false,
                    drag_screen: false,
                    system_control: false,
                },
                ..Default::default()
            },
            press_hotkey: false,
            set_avatar_state: false,
            available_animation_clips: Vec::new(),
        };

        let bundle = build_desktop_tools(&cfg).unwrap();
        assert!(bundle.registry.is_empty());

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

        let no_control = build_desktop_tools(&DesktopToolsConfig {
            common: CommonToolsConfig {
                tavily_api_key: Some("tvly-123".to_string()),
                enabled_tools: CommonToolEnableConfig {
                    type_text: false,
                    clipboard: false,
                    scroll_screen: false,
                    system_control: false,
                    ..Default::default()
                },
                ..Default::default()
            },
            press_hotkey: false,
            set_avatar_state: true,
            available_animation_clips: Vec::new(),
        })
        .unwrap();
        assert_eq!(
            no_control.registry.names(),
            vec![
                WEB_SEARCH_TOOL_NAME,
                WAIT_TOOL_NAME,
                SET_AVATAR_STATE_TOOL_NAME,
            ]
        );
    }

    #[test]
    fn build_desktop_tools_registers_vlm_pointer_tools_and_rejects_invalid_vlm() {
        let vlm_cfg = vlm_client::VlmClientConfig {
            profile: vlm_client::GroundingProfile::Holo3_1,
            base_url: "http://127.0.0.1:8000/v1".to_string(),
            model: None,
            api_key: None,
            timeout: vlm_client::DEFAULT_VLM_TIMEOUT,
        };

        let with_vlm = build_desktop_tools(&DesktopToolsConfig {
            common: CommonToolsConfig {
                vlm: Some(vlm_cfg),
                ..Default::default()
            },
            ..Default::default()
        })
        .unwrap();
        assert_eq!(
            with_vlm.registry.names(),
            vec![
                TYPE_TEXT_TOOL_NAME,
                CLIPBOARD_TOOL_NAME,
                CLICK_SCREEN_TOOL_NAME,
                SCROLL_SCREEN_TOOL_NAME,
                DRAG_SCREEN_TOOL_NAME,
                SYSTEM_CONTROL_TOOL_NAME,
                WAIT_TOOL_NAME,
                PRESS_HOTKEY_TOOL_NAME,
                SET_AVATAR_STATE_TOOL_NAME,
            ]
        );

        let invalid_cfg = DesktopToolsConfig {
            common: CommonToolsConfig {
                vlm: Some(vlm_client::VlmClientConfig {
                    profile: vlm_client::GroundingProfile::Holo3_1,
                    base_url: "not-a-url".to_string(),
                    model: None,
                    api_key: None,
                    timeout: vlm_client::DEFAULT_VLM_TIMEOUT,
                }),
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(build_desktop_tools(&invalid_cfg).is_err());
    }

    #[test]
    fn all_registered_desktop_tools_have_expected_behavior_and_scheduling() {
        let vlm_cfg = vlm_client::VlmClientConfig {
            profile: vlm_client::GroundingProfile::Holo3_1,
            base_url: "http://127.0.0.1:8000/v1".to_string(),
            model: None,
            api_key: None,
            timeout: vlm_client::DEFAULT_VLM_TIMEOUT,
        };
        let bundle = build_desktop_tools(&DesktopToolsConfig {
            common: CommonToolsConfig {
                tavily_api_key: Some("tvly-123".to_string()),
                vlm: Some(vlm_cfg),
                ..Default::default()
            },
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
}
