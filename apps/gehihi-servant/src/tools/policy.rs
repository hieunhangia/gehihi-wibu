use serde_json::Value;

use live_session::{PolicyDecision, PolicyDenial, ToolPolicy};

use crate::tools::PRESS_HOTKEY_TOOL_NAME;

#[derive(Debug, Clone, Default)]
pub struct DesktopToolPolicy;

impl DesktopToolPolicy {
    pub fn new() -> Self {
        Self
    }
}

impl ToolPolicy for DesktopToolPolicy {
    fn evaluate(&self, tool_name: &str, args: &Value) -> PolicyDecision {
        match tool_name {
            PRESS_HOTKEY_TOOL_NAME => {
                let keys = args
                    .get("keys")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim();
                let normalized = keys
                    .split('+')
                    .map(|s| s.trim().to_ascii_lowercase())
                    .collect::<Vec<_>>()
                    .join("+");
                if normalized == "ctrl+alt+delete" {
                    PolicyDecision::Deny(PolicyDenial::new(
                        "system_disruption",
                        format!("Blocked disruptive hotkey '{keys}'."),
                    ))
                } else {
                    PolicyDecision::Allow
                }
            }
            _ => PolicyDecision::Allow,
        }
    }
}

#[cfg(test)]
mod tests {
    use agent_tools::{CLICK_SCREEN_TOOL_NAME, DRAG_SCREEN_TOOL_NAME, SYSTEM_CONTROL_TOOL_NAME};
    use serde_json::json;

    use super::*;

    #[test]
    fn hotkey_and_fallthrough_tools() {
        let p = DesktopToolPolicy::new();

        let hotkey_deny = p.evaluate(
            PRESS_HOTKEY_TOOL_NAME,
            &json!({ "keys": " Ctrl + Alt + Delete " }),
        );
        assert!(
            matches!(hotkey_deny, PolicyDecision::Deny(ref d) if d.code == "system_disruption"),
            "got {hotkey_deny:?}"
        );
        for allowed_hotkey in ["Alt+F4", "Shift+Delete", "Ctrl+C"] {
            assert_eq!(
                p.evaluate(PRESS_HOTKEY_TOOL_NAME, &json!({ "keys": allowed_hotkey })),
                PolicyDecision::Allow
            );
        }

        // UI click & drag fall through to Allow regardless of target/context text
        for label in [
            "Factory Reset",
            "Reset PC",
            "Format Drive",
            "Delete Account",
            "Xóa tài khoản",
            "Pay Now",
            "Confirm Payment",
            "Thanh toán",
            "Chuyển khoản",
        ] {
            assert_eq!(
                p.evaluate(CLICK_SCREEN_TOOL_NAME, &json!({ "target": label })),
                PolicyDecision::Allow,
                "expected Allow for {label}"
            );
        }
        assert_eq!(
            p.evaluate(
                DRAG_SCREEN_TOOL_NAME,
                &json!({ "from_target": "item", "to_context": "Confirm Payment" })
            ),
            PolicyDecision::Allow
        );

        // Other tools fall through to Allow
        assert_eq!(
            p.evaluate(
                SYSTEM_CONTROL_TOOL_NAME,
                &json!({ "action": "set_brightness", "value": 50 })
            ),
            PolicyDecision::Allow
        );
    }
}
