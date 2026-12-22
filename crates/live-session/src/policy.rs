use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const DEFAULT_APPROVAL_TIMEOUT_SECS: u64 = 20;
pub const MIN_APPROVAL_TIMEOUT_SECS: u64 = 5;
pub const MAX_APPROVAL_TIMEOUT_SECS: u64 = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskTier {
    ReadOnly,
    Reversible,
    Sensitive,
    Forbidden,
}

impl RiskTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Reversible => "reversible",
            Self::Sensitive => "sensitive",
            Self::Forbidden => "forbidden",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalProposal {
    pub risk_tier: RiskTier,
    pub title: String,
    pub summary: String,
    pub detail: String,
    pub reason: String,
}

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
    Allow { tier: RiskTier },
    RequireApproval(ApprovalProposal),
    Deny(PolicyDenial),
}

pub trait ToolPolicy: Send + Sync {
    fn evaluate(&self, tool_name: &str, args: &Value) -> PolicyDecision;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct AllowAllPolicy;

impl ToolPolicy for AllowAllPolicy {
    fn evaluate(&self, _tool_name: &str, _args: &Value) -> PolicyDecision {
        PolicyDecision::Allow {
            tier: RiskTier::Reversible,
        }
    }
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

    #[test]
    fn allow_all_policy_allows_reversible() {
        let policy = AllowAllPolicy;
        assert_eq!(
            policy.evaluate("any", &json!({})),
            PolicyDecision::Allow {
                tier: RiskTier::Reversible
            }
        );
    }
}
