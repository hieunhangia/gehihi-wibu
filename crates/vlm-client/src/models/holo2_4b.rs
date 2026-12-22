use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::{GroundingRequest, GroundingResult};

use super::{
    GroundingModelAdapter, GroundingProfile, extract_first_json_value, format_target_with_context,
    normalize_1000, strip_markdown_fences, strip_thinking_blocks,
};

pub struct Holo2_4bAdapter;

impl GroundingModelAdapter for Holo2_4bAdapter {
    fn profile(&self) -> GroundingProfile {
        GroundingProfile::Holo2_4b
    }

    fn build_request_body(&self, model: &str, req: &GroundingRequest<'_>, data_url: &str) -> Value {
        let target_desc = format_target_with_context(req.target, req.context);
        let prompt = format!(
            "Localize an element on the GUI image according to the provided target and output a click position.\n * You must output a valid JSON following the format: {{\"properties\": {{\"x\": {{\"description\": \"The x coordinate, number between 0 and 1000.\", \"maximum\": 1000, \"minimum\": 0, \"title\": \"X\", \"type\": \"integer\"}}, \"y\": {{\"description\": \"The y coordinate, number between 0 and 1000.\", \"maximum\": 1000, \"minimum\": 0, \"title\": \"Y\", \"type\": \"integer\"}}}}, \"required\": [\"x\", \"y\"], \"title\": \"ClickCoordinates\", \"type\": \"object\"}}\n Your target is:\n{target_desc}"
        );

        json!({
            "model": model,
            "temperature": 0.0,
            "max_tokens": 64,
            "chat_template_kwargs": { "enable_thinking": false },
            "messages": [{
                "role": "user",
                "content": [
                    {
                        "type": "image_url",
                        "image_url": { "url": data_url }
                    },
                    {
                        "type": "text",
                        "text": prompt
                    }
                ]
            }]
        })
    }

    fn parse_response(&self, raw_text: &str) -> Result<GroundingResult> {
        let without_think = strip_thinking_blocks(raw_text);
        let stripped = strip_markdown_fences(&without_think);

        if let Some(json_slice) = extract_first_json_value(stripped)
            && let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(json_slice)
        {
            if obj.get("found").and_then(Value::as_bool) == Some(false) {
                let reason = obj
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                return Ok(GroundingResult {
                    found: false,
                    point: None,
                    reason,
                });
            }

            let x = obj
                .get("x")
                .and_then(Value::as_f64)
                .context("Holo2-4B grounding JSON missing numeric 'x'")?;
            let y = obj
                .get("y")
                .and_then(Value::as_f64)
                .context("Holo2-4B grounding JSON missing numeric 'y'")?;

            if !x.is_finite() || !y.is_finite() {
                bail!("Holo2-4B grounding coordinates must be finite");
            }
            if x < 0.0 || y < 0.0 {
                return Ok(GroundingResult {
                    found: false,
                    point: None,
                    reason: Some("element not on screen".to_string()),
                });
            }

            let point = normalize_1000(x, y)?;
            return Ok(GroundingResult {
                found: true,
                point: Some(point),
                reason: None,
            });
        }

        if let Some((x, y)) = parse_click_pattern(stripped) {
            if !x.is_finite() || !y.is_finite() {
                bail!("Holo2-4B Click coordinates must be finite");
            }
            if x < 0.0 || y < 0.0 {
                return Ok(GroundingResult {
                    found: false,
                    point: None,
                    reason: Some("element not on screen".to_string()),
                });
            }
            let point = normalize_1000(x, y)?;
            return Ok(GroundingResult {
                found: true,
                point: Some(point),
                reason: None,
            });
        }

        bail!("no valid Holo2-4B JSON coordinates or Click(x, y) pattern found in response");
    }
}

fn parse_click_pattern(input: &str) -> Option<(f64, f64)> {
    const PREFIX: &str = "click(";
    let lower = input.to_ascii_lowercase();
    let start = lower.find(PREFIX)? + PREFIX.len();
    let rest = &input[start..];
    let end = rest.find(')')?;
    let inner = &rest[..end];
    let (raw_x, raw_y) = inner.split_once(',')?;
    let x = raw_x.trim().parse::<f64>().ok()?;
    let y = raw_y.trim().parse::<f64>().ok()?;
    Some((x, y))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GroundingPoint;

    #[test]
    fn builds_expected_request_body_with_click_coordinates_schema() {
        let adapter = Holo2_4bAdapter;
        let req = GroundingRequest {
            target: "Close icon",
            context: Some("window titlebar"),
            image_bytes: b"jpg",
            mime_type: "image/jpeg",
        };
        let body = adapter.build_request_body(
            "Hcompany/Holo2-4B",
            &req,
            "data:image/jpeg;base64,anBn",
        );

        assert_eq!(body["model"], "Hcompany/Holo2-4B");
        assert_eq!(body["temperature"], 0.0);
        assert_eq!(body["max_tokens"], 64);
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], false);

        let content = body["messages"][0]["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["type"], "image_url");
        assert_eq!(
            content[0]["image_url"]["url"],
            "data:image/jpeg;base64,anBn"
        );
        assert_eq!(content[1]["type"], "text");
        let text = content[1]["text"].as_str().unwrap();
        assert!(text.contains(r#""title": "ClickCoordinates""#));
        assert!(text.contains("Your target is:\nClose icon (window titlebar)"));
    }

    #[test]
    fn parses_json_not_found_click_fallback_thinking_and_errors() {
        let adapter = Holo2_4bAdapter;

        let res = adapter
            .parse_response(r#"<think>checking...</think>{"x":485,"y":201}"#)
            .unwrap();
        assert_eq!(
            res,
            GroundingResult {
                found: true,
                point: Some(GroundingPoint { x: 0.485, y: 0.201 }),
                reason: None,
            }
        );

        let res = adapter.parse_response(r#"{"x":-1,"y":-1}"#).unwrap();
        assert_eq!(
            res,
            GroundingResult {
                found: false,
                point: None,
                reason: Some("element not on screen".to_string()),
            }
        );

        let res = adapter
            .parse_response(r#"{"found":false,"reason":"hidden"}"#)
            .unwrap();
        assert_eq!(
            res,
            GroundingResult {
                found: false,
                point: None,
                reason: Some("hidden".to_string()),
            }
        );

        let res = adapter.parse_response("Click(500, 250)").unwrap();
        assert_eq!(
            res,
            GroundingResult {
                found: true,
                point: Some(GroundingPoint { x: 0.5, y: 0.25 }),
                reason: None,
            }
        );

        let res = adapter.parse_response("click(-1, -1)").unwrap();
        assert_eq!(
            res,
            GroundingResult {
                found: false,
                point: None,
                reason: Some("element not on screen".to_string()),
            }
        );

        assert!(adapter.parse_response(r#"{"x":1001,"y":200}"#).is_err());
        assert!(adapter.parse_response("Click(1001, 200)").is_err());
        assert!(adapter.parse_response("nothing here").is_err());
    }
}
