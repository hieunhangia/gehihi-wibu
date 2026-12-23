use anyhow::{Context, Result};
use serde_json::{Map, Value, json};

use crate::{GroundingRequest, GroundingResult};

use super::{
    GroundingModelAdapter, GroundingProfile, extract_first_json_value, format_target_with_context,
    normalize_1000, strip_markdown_fences, strip_thinking_blocks,
};

pub struct ManinaHd1_1Adapter;

impl GroundingModelAdapter for ManinaHd1_1Adapter {
    fn profile(&self) -> GroundingProfile {
        GroundingProfile::ManinaHd1_1
    }

    fn build_request_body(&self, model: &str, req: &GroundingRequest<'_>, data_url: &str) -> Value {
        let target_desc = format_target_with_context(req.target, req.context);
        let prompt = format!(
            "Locate \"{target_desc}\" in this screenshot and output its bounding box as JSON: {{\"bbox_2d\": [x1, y1, x2, y2]}}."
        );

        json!({
            "model": model,
            "temperature": 0.0,
            "top_p": 1.0,
            "max_tokens": 256,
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
        let json_slice = extract_first_json_value(stripped)
            .context("no JSON object found in Manina-HD-1.1 response")?;
        let obj: Map<String, Value> = serde_json::from_str(json_slice)
            .context("failed to parse Manina-HD-1.1 grounding JSON object")?;

        let bbox_val = obj
            .get("bbox_2d")
            .context("Manina-HD-1.1 grounding JSON missing 'bbox_2d'")?;

        if bbox_val.is_null() {
            return Ok(GroundingResult {
                found: false,
                point: None,
                reason: Some("not found".to_string()),
            });
        }

        let arr = bbox_val
            .as_array()
            .filter(|a| a.len() == 4)
            .context("Manina-HD-1.1 'bbox_2d' must be an array of 4 numbers or null")?;
        let xmin = arr[0]
            .as_f64()
            .context("Manina-HD-1.1 'bbox_2d[0]' must be numeric")?;
        let ymin = arr[1]
            .as_f64()
            .context("Manina-HD-1.1 'bbox_2d[1]' must be numeric")?;
        let xmax = arr[2]
            .as_f64()
            .context("Manina-HD-1.1 'bbox_2d[2]' must be numeric")?;
        let ymax = arr[3]
            .as_f64()
            .context("Manina-HD-1.1 'bbox_2d[3]' must be numeric")?;

        let _ = normalize_1000(xmin, ymin)?;
        let _ = normalize_1000(xmax, ymax)?;
        let point = normalize_1000((xmin + xmax) / 2.0, (ymin + ymax) / 2.0)?;

        Ok(GroundingResult {
            found: true,
            point: Some(point),
            reason: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GroundingPoint;

    #[test]
    fn builds_expected_request_body_with_bbox_prompt() {
        let adapter = ManinaHd1_1Adapter;
        let req = GroundingRequest {
            target: "Share button",
            context: Some("top bar"),
            image_bytes: b"png",
            mime_type: "image/png",
        };
        let body = adapter.build_request_body(
            "manina-ai/Manina-4B-HD-1.1",
            &req,
            "data:image/png;base64,cG5n",
        );

        assert_eq!(body["model"], "manina-ai/Manina-4B-HD-1.1");
        assert_eq!(body["temperature"], 0.0);
        assert_eq!(body["top_p"], 1.0);
        assert_eq!(body["max_tokens"], 256);
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], false);

        let content = body["messages"][0]["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["type"], "image_url");
        assert_eq!(content[0]["image_url"]["url"], "data:image/png;base64,cG5n");
        assert_eq!(content[1]["type"], "text");
        assert_eq!(
            content[1]["text"],
            r#"Locate "Share button (top bar)" in this screenshot and output its bounding box as JSON: {"bbox_2d": [x1, y1, x2, y2]}."#
        );
    }

    #[test]
    fn parses_bbox_null_thinking_fences_and_rejects_invalid() {
        let adapter = ManinaHd1_1Adapter;

        let res = adapter
            .parse_response(r#"<think>locating</think>{"bbox_2d":[200,400,600,800]}"#)
            .unwrap();
        assert_eq!(
            res,
            GroundingResult {
                found: true,
                point: Some(GroundingPoint { x: 0.4, y: 0.6 }),
                reason: None,
            }
        );

        let res = adapter
            .parse_response("```json\n{\"bbox_2d\":null}\n```")
            .unwrap();
        assert_eq!(
            res,
            GroundingResult {
                found: false,
                point: None,
                reason: Some("not found".to_string()),
            }
        );

        assert!(adapter.parse_response(r#"{"bbox_2d":[0,0,1001,500]}"#).is_err());
        assert!(adapter.parse_response(r#"{"bbox_2d":[-1,0,500,500]}"#).is_err());
        assert!(adapter.parse_response(r#"{"bbox_2d":[100,200]}"#).is_err());
        assert!(adapter.parse_response(r#"{"x":500,"y":250}"#).is_err());
        assert!(adapter.parse_response("nothing here").is_err());
    }
}
