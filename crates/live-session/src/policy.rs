use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyDenial {
    pub code: &'static str,
    pub message: String,
}

impl PolicyDenial {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn to_response_value(&self) -> Value {
        json!({
            "error": self.message,
            "policy": {
                "action": "deny",
                "code": self.code,
                "instruction": "Do not retry or bypass this policy block. Inform the user briefly."
            }
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyDecision {
    Allow,
    Deny(PolicyDenial),
}

pub trait ToolPolicy: Send + Sync {
    fn evaluate(&self, tool_name: &str, args: &Value) -> PolicyDecision;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_denial_serializes_expected_envelope() {
        let denial = PolicyDenial::new("secret_access", "Blocked reading .env");
        let val = denial.to_response_value();
        assert_eq!(val["error"], "Blocked reading .env");
        assert_eq!(val["policy"]["action"], "deny");
        assert_eq!(val["policy"]["code"], "secret_access");
    }
}
