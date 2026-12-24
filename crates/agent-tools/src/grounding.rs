use std::sync::Arc;

use serde_json::Value;

use desktop_io::control::{MouseButton, ScreenSnapshot};
use live_session::tool::BoxFuture;
use vlm_client::{GroundingRequest, VlmClient};
pub use vlm_client::{GroundingPoint, GroundingResult};

pub const MAX_GROUNDING_TARGET_CHARS: usize = 500;
pub const MAX_GROUNDING_CONTEXT_CHARS: usize = 500;

pub(crate) fn parse_required_target(args: &Value, field: &str) -> Result<String, String> {
    let Some(raw) = args.get(field).and_then(Value::as_str) else {
        return Err(format!(
            "Missing or invalid '{field}' argument: expected a non-empty string."
        ));
    };

    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!(
            "Invalid '{field}' argument: expected a non-empty string."
        ));
    }

    if trimmed.chars().count() > MAX_GROUNDING_TARGET_CHARS {
        return Err(format!(
            "Invalid '{field}' argument: exceeds maximum length of {MAX_GROUNDING_TARGET_CHARS} characters."
        ));
    }

    Ok(trimmed.to_string())
}

pub(crate) fn parse_optional_text(
    args: &Value,
    field: &str,
    max_chars: usize,
) -> Result<Option<String>, String> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(raw)) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            if trimmed.chars().count() > max_chars {
                return Err(format!(
                    "Invalid '{field}' argument: exceeds maximum length of {max_chars} characters."
                ));
            }
            Ok(Some(trimmed.to_string()))
        }
        Some(_) => Err(format!("Invalid '{field}' argument: expected a string.")),
    }
}

pub(crate) fn parse_optional_mouse_button(args: &Value) -> Result<MouseButton, String> {
    match args.get("button") {
        None | Some(Value::Null) => Ok(MouseButton::Left),
        Some(Value::String(raw)) => MouseButton::parse(raw).ok_or_else(|| {
            format!(
                "Invalid 'button' argument '{raw}': expected one of 'left', 'right', 'middle'."
            )
        }),
        Some(_) => Err(
            "Invalid 'button' argument: expected a string ('left', 'right', or 'middle')."
                .to_string(),
        ),
    }
}

pub trait ScreenGrounder: Send + Sync {
    fn locate<'a>(
        &'a self,
        target: &'a str,
        context: Option<&'a str>,
        snapshot: &'a ScreenSnapshot,
    ) -> BoxFuture<'a, anyhow::Result<GroundingResult>>;
}

pub struct VlmScreenGrounder {
    client: VlmClient,
}

impl VlmScreenGrounder {
    pub fn new(client: VlmClient) -> Self {
        Self { client }
    }
}

impl ScreenGrounder for VlmScreenGrounder {
    fn locate<'a>(
        &'a self,
        target: &'a str,
        context: Option<&'a str>,
        snapshot: &'a ScreenSnapshot,
    ) -> BoxFuture<'a, anyhow::Result<GroundingResult>> {
        Box::pin(async move {
            let req = GroundingRequest {
                target,
                context,
                image_bytes: snapshot.data.as_ref(),
                mime_type: snapshot.mime_type,
            };
            self.client.locate(&req).await
        })
    }
}

impl<T: ScreenGrounder + ?Sized> ScreenGrounder for Arc<T> {
    fn locate<'a>(
        &'a self,
        target: &'a str,
        context: Option<&'a str>,
        snapshot: &'a ScreenSnapshot,
    ) -> BoxFuture<'a, anyhow::Result<GroundingResult>> {
        (**self).locate(target, context, snapshot)
    }
}
