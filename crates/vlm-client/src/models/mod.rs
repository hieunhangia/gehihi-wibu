mod holo3_1;
mod lfm3_vl;
mod manina_hd_1_1;

use anyhow::{Result, bail};
use serde_json::Value;

use crate::{GroundingPoint, GroundingRequest, GroundingResult};

pub use holo3_1::Holo3_1Adapter;
pub use lfm3_vl::Lfm3VlAdapter;
pub use manina_hd_1_1::ManinaHd1_1Adapter;

static LFM3_VL_ADAPTER: Lfm3VlAdapter = Lfm3VlAdapter;
static HOLO3_1_ADAPTER: Holo3_1Adapter = Holo3_1Adapter;
static MANINA_HD_1_1_ADAPTER: ManinaHd1_1Adapter = ManinaHd1_1Adapter;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroundingProfile {
    Lfm3Vl,
    Holo3_1,
    ManinaHd1_1,
}

impl GroundingProfile {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "lfm3-vl" => Some(Self::Lfm3Vl),
            "holo3.1" => Some(Self::Holo3_1),
            "manina-hd-1.1" => Some(Self::ManinaHd1_1),
            _ => None,
        }
    }

    pub fn canonical_id(self) -> &'static str {
        match self {
            Self::Lfm3Vl => "lfm3-vl",
            Self::Holo3_1 => "holo3.1",
            Self::ManinaHd1_1 => "manina-hd-1.1",
        }
    }

    pub fn default_model_name(self) -> &'static str {
        match self {
            Self::Lfm3Vl => "LiquidAI/LFM3-VL-2B",
            Self::Holo3_1 => "Hcompany/Holo-3.1-4B",
            Self::ManinaHd1_1 => "manina-ai/Manina-4B-HD-1.1",
        }
    }

    pub fn adapter(self) -> &'static dyn GroundingModelAdapter {
        match self {
            Self::Lfm3Vl => &LFM3_VL_ADAPTER,
            Self::Holo3_1 => &HOLO3_1_ADAPTER,
            Self::ManinaHd1_1 => &MANINA_HD_1_1_ADAPTER,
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
            GroundingProfile::parse("lfm3-vl"),
            Some(GroundingProfile::Lfm3Vl)
        );
        assert_eq!(
            GroundingProfile::parse("holo3.1"),
            Some(GroundingProfile::Holo3_1)
        );
        assert_eq!(
            GroundingProfile::parse("manina-hd-1.1"),
            Some(GroundingProfile::ManinaHd1_1)
        );

        assert_eq!(GroundingProfile::parse("qwen"), None);
        assert_eq!(GroundingProfile::parse("LFM3-VL"), None);
        assert_eq!(GroundingProfile::parse(""), None);

        assert_eq!(GroundingProfile::Lfm3Vl.canonical_id(), "lfm3-vl");
        assert_eq!(GroundingProfile::Holo3_1.canonical_id(), "holo3.1");
        assert_eq!(
            GroundingProfile::ManinaHd1_1.canonical_id(),
            "manina-hd-1.1"
        );

        assert_eq!(
            GroundingProfile::Lfm3Vl.default_model_name(),
            "LiquidAI/LFM3-VL-2B"
        );
        assert_eq!(
            GroundingProfile::Holo3_1.default_model_name(),
            "Hcompany/Holo-3.1-4B"
        );
        assert_eq!(
            GroundingProfile::ManinaHd1_1.default_model_name(),
            "manina-ai/Manina-4B-HD-1.1"
        );

        assert_eq!(
            GroundingProfile::Lfm3Vl.adapter().profile(),
            GroundingProfile::Lfm3Vl
        );
        assert_eq!(
            GroundingProfile::Holo3_1.adapter().profile(),
            GroundingProfile::Holo3_1
        );
        assert_eq!(
            GroundingProfile::ManinaHd1_1.adapter().profile(),
            GroundingProfile::ManinaHd1_1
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
