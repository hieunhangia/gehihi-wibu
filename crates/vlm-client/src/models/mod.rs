mod holo2_4b;
mod lfm3_vl_2b;

use anyhow::{Result, bail};
use serde_json::Value;

use crate::{GroundingPoint, GroundingRequest, GroundingResult};

pub use holo2_4b::Holo2_4bAdapter;
pub use lfm3_vl_2b::Lfm3Vl2bAdapter;

static LFM3_VL_2B_ADAPTER: Lfm3Vl2bAdapter = Lfm3Vl2bAdapter;
static HOLO2_4B_ADAPTER: Holo2_4bAdapter = Holo2_4bAdapter;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroundingProfile {
    Lfm3Vl2b,
    Holo2_4b,
}

impl GroundingProfile {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "lfm3-vl-2b" | "lfm3_vl_2b" | "liquidai/lfm3-vl-2b" => Some(Self::Lfm3Vl2b),
            "holo2-4b" | "holo2_4b" | "hcompany/holo2-4b" => Some(Self::Holo2_4b),
            _ => None,
        }
    }

    pub fn canonical_id(self) -> &'static str {
        match self {
            Self::Lfm3Vl2b => "lfm3-vl-2b",
            Self::Holo2_4b => "holo2-4b",
        }
    }

    pub fn default_model_name(self) -> &'static str {
        match self {
            Self::Lfm3Vl2b => "LiquidAI/LFM3-VL-2B",
            Self::Holo2_4b => "Hcompany/Holo2-4B",
        }
    }

    pub fn adapter(self) -> &'static dyn GroundingModelAdapter {
        match self {
            Self::Lfm3Vl2b => &LFM3_VL_2B_ADAPTER,
            Self::Holo2_4b => &HOLO2_4B_ADAPTER,
        }
    }
}

pub trait GroundingModelAdapter: Send + Sync {
    fn profile(&self) -> GroundingProfile;
    fn build_request_body(&self, model: &str, req: &GroundingRequest<'_>, data_url: &str) -> Value;
    fn parse_response(&self, raw_text: &str) -> Result<GroundingResult>;
}

/// Remove any `<think>...</think>` blocks (case-insensitive tag match).
/// If an unclosed `<think>` tag is found, keep the text before `<think>` if non-empty,
/// otherwise return the remainder after `<think>`.
pub(crate) fn strip_thinking_blocks(input: &str) -> String {
    const OPEN_TAG: &str = "<think>";
    const CLOSE_TAG: &str = "</think>";

    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;

    while cursor < input.len() {
        let rest = &input[cursor..];
        let lower = rest.to_ascii_lowercase();
        let Some(open_rel) = lower.find(OPEN_TAG) else {
            out.push_str(rest);
            break;
        };

        out.push_str(&rest[..open_rel]);
        let after_open = open_rel + OPEN_TAG.len();

        if let Some(close_rel) = lower[after_open..].find(CLOSE_TAG) {
            cursor += after_open + close_rel + CLOSE_TAG.len();
        } else {
            if out.trim().is_empty() {
                return rest[after_open..].trim().to_string();
            }
            break;
        }
    }

    out.trim().to_string()
}

pub(crate) fn strip_markdown_fences(input: &str) -> &str {
    let trimmed = input.trim();
    if let Some(after_open) = trimmed.strip_prefix("```") {
        let after_lang = if let Some(newline_pos) = after_open.find('\n') {
            let lang = after_open[..newline_pos].trim();
            if lang.is_empty() || lang.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                &after_open[newline_pos + 1..]
            } else {
                return trimmed;
            }
        } else {
            return trimmed;
        };

        if let Some(inner) = after_lang.trim_end().strip_suffix("```") {
            return inner.trim();
        }
    }
    trimmed
}

/// Find the first balanced JSON object `{...}` or array `[...]`, respecting string literals
/// and escapes, picking whichever opens earlier.
pub(crate) fn extract_first_json_value(input: &str) -> Option<&str> {
    let mut in_string = false;
    let mut escape = false;
    let mut stack: Vec<char> = Vec::new();
    let mut start = None;

    for (idx, ch) in input.char_indices() {
        if in_string {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }

        if stack.is_empty() {
            if ch == '{' || ch == '[' {
                start = Some(idx);
                stack.push(if ch == '{' { '}' } else { ']' });
            }
            continue;
        }

        match ch {
            '"' => in_string = true,
            '{' => stack.push('}'),
            '[' => stack.push(']'),
            '}' | ']' => {
                if stack.last() == Some(&ch) {
                    stack.pop();
                    if stack.is_empty()
                        && let Some(s) = start
                    {
                        return Some(&input[s..=idx]);
                    }
                } else {
                    stack.clear();
                    start = None;
                }
            }
            _ => {}
        }
    }

    None
}

pub(crate) fn normalize_1000(raw_x: f64, raw_y: f64) -> Result<GroundingPoint> {
    if !raw_x.is_finite() || !raw_y.is_finite() {
        bail!("VLM grounding coordinates must be finite");
    }
    if !(0.0..=1000.0).contains(&raw_x) || !(0.0..=1000.0).contains(&raw_y) {
        bail!("VLM grounding coordinates ({raw_x}, {raw_y}) out of range 0..=1000");
    }
    Ok(GroundingPoint {
        x: raw_x / 1000.0,
        y: raw_y / 1000.0,
    })
}

pub(crate) fn format_target_with_context(target: &str, context: Option<&str>) -> String {
    let target = target.trim();
    match context.map(str::trim).filter(|s| !s.is_empty()) {
        Some(ctx) => format!("{target} ({ctx})"),
        None => target.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_parse_canonical_id_and_default_model() {
        assert_eq!(
            GroundingProfile::parse("lfm3-vl-2b"),
            Some(GroundingProfile::Lfm3Vl2b)
        );
        assert_eq!(
            GroundingProfile::parse(" LFM3_VL_2B "),
            Some(GroundingProfile::Lfm3Vl2b)
        );
        assert_eq!(
            GroundingProfile::parse("LiquidAI/LFM3-VL-2B"),
            Some(GroundingProfile::Lfm3Vl2b)
        );

        assert_eq!(
            GroundingProfile::parse("holo2-4b"),
            Some(GroundingProfile::Holo2_4b)
        );
        assert_eq!(
            GroundingProfile::parse(" HOLO2_4B "),
            Some(GroundingProfile::Holo2_4b)
        );
        assert_eq!(
            GroundingProfile::parse("Hcompany/Holo2-4B"),
            Some(GroundingProfile::Holo2_4b)
        );

        assert_eq!(GroundingProfile::parse("qwen"), None);
        assert_eq!(GroundingProfile::parse("gemini"), None);
        assert_eq!(GroundingProfile::parse(""), None);

        assert_eq!(GroundingProfile::Lfm3Vl2b.canonical_id(), "lfm3-vl-2b");
        assert_eq!(GroundingProfile::Holo2_4b.canonical_id(), "holo2-4b");

        assert_eq!(
            GroundingProfile::Lfm3Vl2b.default_model_name(),
            "LiquidAI/LFM3-VL-2B"
        );
        assert_eq!(
            GroundingProfile::Holo2_4b.default_model_name(),
            "Hcompany/Holo2-4B"
        );

        assert_eq!(
            GroundingProfile::Lfm3Vl2b.adapter().profile(),
            GroundingProfile::Lfm3Vl2b
        );
        assert_eq!(
            GroundingProfile::Holo2_4b.adapter().profile(),
            GroundingProfile::Holo2_4b
        );
    }

    #[test]
    fn shared_helpers_behave_as_expected() {
        assert_eq!(
            strip_thinking_blocks("<THINK>reasoning</think>[{\"point_2d\":[500,250]}]"),
            "[{\"point_2d\":[500,250]}]"
        );
        assert_eq!(
            strip_thinking_blocks("{\"x\":1,\"y\":2}<think>unclosed"),
            "{\"x\":1,\"y\":2}"
        );
        assert_eq!(
            strip_thinking_blocks("<think>only remainder"),
            "only remainder"
        );
        assert_eq!(
            extract_first_json_value("prefix [{\"a\": \"}\"}] suffix"),
            Some("[{\"a\": \"}\"}]")
        );
        assert_eq!(
            extract_first_json_value("prefix {\"a\": [1, 2]} suffix"),
            Some("{\"a\": [1, 2]}")
        );
        assert_eq!(
            format_target_with_context("Save", Some("top toolbar")),
            "Save (top toolbar)"
        );
        assert_eq!(format_target_with_context("Save", Some("   ")), "Save");
        assert_eq!(format_target_with_context("Save", None), "Save");
        assert_eq!(
            normalize_1000(500.0, 250.0).unwrap(),
            GroundingPoint { x: 0.5, y: 0.25 }
        );
        assert!(normalize_1000(-1.0, 500.0).is_err());
        assert!(normalize_1000(1001.0, 500.0).is_err());
        assert!(normalize_1000(f64::NAN, 500.0).is_err());
    }
}
