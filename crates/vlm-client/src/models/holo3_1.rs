use anyhow::{Context, Result};
use serde_json::{Map, Value, json};

use crate::{GroundingRequest, GroundingResult};

use super::{
    GroundingModelAdapter, GroundingProfile, extract_first_json_value, format_target_with_context,
    normalize_1000, strip_markdown_fences, strip_thinking_blocks,
};

pub struct Holo3_1Adapter;

impl GroundingModelAdapter for Holo3_1Adapter {
    fn profile(&self) -> GroundingProfile {
        GroundingProfile::Holo3_1
    }

    fn build_request_body(&self, model: &str, req: &GroundingRequest<'_>, data_url: &str) -> Value {
        let target_desc = format_target_with_context(req.target, req.context);
        let schema = visual_localizer_schema();
        let prompt = format!(
            "Localize an element on the GUI image according to the provided target and output a click position.\n * You must output a valid JSON following the format: {schema}\n Your target is:\n{target_desc}"
        );

        json!({
            "model": model,
            "temperature": 0.0,
            "top_p": 1.0,
            "max_tokens": 256,
            "chat_template_kwargs": { "enable_thinking": false },
            "response_format": {
                "type": "json_schema",
                "json_schema": {
                    "name": "VisualLocalizerOutput",
                    "strict": true,
                    "schema": schema
                }
            },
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
        let json_slice = extract_first_json_value(stripped)
            .context("no JSON object found in Holo3.1 response")?;
        let obj: Map<String, Value> = serde_json::from_str(json_slice)
            .context("failed to parse Holo3.1 grounding JSON object")?;

        let x = obj
            .get("x")
            .and_then(Value::as_f64)
            .context("Holo3.1 grounding JSON missing numeric 'x'")?;
        let y = obj
            .get("y")
            .and_then(Value::as_f64)
            .context("Holo3.1 grounding JSON missing numeric 'y'")?;

        let point = normalize_1000(x, y)?;
        Ok(GroundingResult {
            found: true,
            point: Some(point),
            reason: None,
        })
    }
}

fn visual_localizer_schema() -> Value {
    json!({
        "additionalProperties": false,
        "properties": {
            "x": {
                "description": "X coordinate as integer in [0, 1000]",
                "maximum": 1000,
                "minimum": 0,
                "title": "X",
                "type": "integer"
            },
            "y": {
                "description": "Y coordinate as integer in [0, 1000]",
                "maximum": 1000,
                "minimum": 0,
                "title": "Y",
                "type": "integer"
            }
        },
        "required": ["x", "y"],
        "title": "VisualLocalizerOutput",
        "type": "object"
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GroundingPoint;

    #[test]
    fn builds_expected_request_body_with_visual_localizer_schema() {
        let adapter = Holo3_1Adapter;
        let req = GroundingRequest {
            target: "Close icon",
            context: Some("window titlebar"),
            image_bytes: b"jpg",
            mime_type: "image/jpeg",
        };
        let body =
            adapter.build_request_body("Hcompany/Holo-3.1-4B", &req, "data:image/jpeg;base64,anBn");

        assert_eq!(body["model"], "Hcompany/Holo-3.1-4B");
        assert_eq!(body["temperature"], 0.0);
        assert_eq!(body["top_p"], 1.0);
        assert_eq!(body["max_tokens"], 256);
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], false);

        let rf = &body["response_format"];
        assert_eq!(rf["type"], "json_schema");
        assert_eq!(rf["json_schema"]["name"], "VisualLocalizerOutput");
        assert_eq!(rf["json_schema"]["strict"], true);
        assert_eq!(rf["json_schema"]["schema"], visual_localizer_schema());

        let content = body["messages"][0]["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["type"], "image_url");
        assert_eq!(
            content[0]["image_url"]["url"],
            "data:image/jpeg;base64,anBn"
        );
        assert_eq!(content[1]["type"], "text");
        let text = content[1]["text"].as_str().unwrap();
        assert!(text.contains(r#""title":"VisualLocalizerOutput""#));
        assert!(text.contains("Your target is:\nClose icon (window titlebar)"));
    }

    #[test]
    fn parses_visual_localizer_json_and_rejects_invalid_outputs() {
        let adapter = Holo3_1Adapter;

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

        let res = adapter
            .parse_response("```json\n{\"x\":0,\"y\":1000}\n```")
            .unwrap();
        assert_eq!(
            res,
            GroundingResult {
                found: true,
                point: Some(GroundingPoint { x: 0.0, y: 1.0 }),
                reason: None,
            }
        );

        assert!(adapter.parse_response(r#"{"x":-1,"y":-1}"#).is_err());
        assert!(adapter.parse_response(r#"{"x":1001,"y":200}"#).is_err());
        assert!(adapter.parse_response("[]").is_err());
        assert!(adapter.parse_response("nothing here").is_err());
    }
}
