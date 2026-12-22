use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};

use crate::{GroundingRequest, GroundingResult};

use super::{
    GroundingModelAdapter, GroundingProfile, extract_first_json_value, format_target_with_context,
    normalize_1000, strip_markdown_fences, strip_thinking_blocks,
};

pub struct Lfm3Vl2bAdapter;

impl GroundingModelAdapter for Lfm3Vl2bAdapter {
    fn profile(&self) -> GroundingProfile {
        GroundingProfile::Lfm3Vl2b
    }

    fn build_request_body(&self, model: &str, req: &GroundingRequest<'_>, data_url: &str) -> Value {
        let target_desc = format_target_with_context(req.target, req.context);
        let prompt = format!(
            "Point to {target_desc}. Return ONLY a JSON array in the exact format [{{\"point_2d\": [x, y], \"label\": \"<label>\"}}], with x and y as integers normalized to 0-1000. If the element is not visible on screen, return []."
        );

        json!({
            "model": model,
            "temperature": 0.1,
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
            .context("no JSON array or object found in LFM3-VL-2B response")?;
        let value: Value = serde_json::from_str(json_slice)
            .context("failed to parse LFM3-VL-2B grounding JSON")?;

        let obj: &Map<String, Value> = match &value {
            Value::Array(items) => {
                if items.is_empty() {
                    return Ok(GroundingResult {
                        found: false,
                        point: None,
                        reason: Some("not found".to_string()),
                    });
                }
                items[0]
                    .as_object()
                    .context("LFM3-VL-2B grounding array element must be a JSON object")?
            }
            Value::Object(map) => map,
            _ => bail!("LFM3-VL-2B grounding JSON must be an array or object"),
        };

        let reason = obj
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let (raw_x, raw_y) = if let Some(point_val) = obj.get("point_2d") {
            let arr = point_val
                .as_array()
                .filter(|a| a.len() == 2)
                .context("LFM3-VL-2B 'point_2d' must be an array of 2 numbers")?;
            let x = arr[0]
                .as_f64()
                .context("LFM3-VL-2B 'point_2d[0]' must be numeric")?;
            let y = arr[1]
                .as_f64()
                .context("LFM3-VL-2B 'point_2d[1]' must be numeric")?;
            (x, y)
        } else if let Some(bbox_val) = obj.get("bbox_2d") {
            let arr = bbox_val
                .as_array()
                .filter(|a| a.len() == 4)
                .context("LFM3-VL-2B 'bbox_2d' must be an array of 4 numbers")?;
            let xmin = arr[0]
                .as_f64()
                .context("LFM3-VL-2B 'bbox_2d[0]' must be numeric")?;
            let ymin = arr[1]
                .as_f64()
                .context("LFM3-VL-2B 'bbox_2d[1]' must be numeric")?;
            let xmax = arr[2]
                .as_f64()
                .context("LFM3-VL-2B 'bbox_2d[2]' must be numeric")?;
            let ymax = arr[3]
                .as_f64()
                .context("LFM3-VL-2B 'bbox_2d[3]' must be numeric")?;
            if ![xmin, ymin, xmax, ymax].iter().all(|v| v.is_finite()) {
                bail!("LFM3-VL-2B 'bbox_2d' contains non-finite coordinates");
            }
            ((xmin + xmax) / 2.0, (ymin + ymax) / 2.0)
        } else {
            bail!("LFM3-VL-2B grounding object missing 'point_2d' or 'bbox_2d'");
        };

        let point = normalize_1000(raw_x, raw_y)?;
        Ok(GroundingResult {
            found: true,
            point: Some(point),
            reason,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GroundingPoint;

    #[test]
    fn builds_expected_request_body_with_image_first() {
        let adapter = Lfm3Vl2bAdapter;
        let req = GroundingRequest {
            target: "Submit button",
            context: Some("bottom right"),
            image_bytes: b"png",
            mime_type: "image/png",
        };
        let body = adapter.build_request_body(
            "LiquidAI/LFM3-VL-2B",
            &req,
            "data:image/png;base64,cG5n",
        );

        assert_eq!(body["model"], "LiquidAI/LFM3-VL-2B");
        assert_eq!(body["temperature"], 0.1);
        assert_eq!(body["top_p"], 1.0);
        assert_eq!(body["max_tokens"], 256);
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], false);

        let content = body["messages"][0]["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["type"], "image_url");
        assert_eq!(content[0]["image_url"]["url"], "data:image/png;base64,cG5n");
        assert_eq!(content[1]["type"], "text");
        let text = content[1]["text"].as_str().unwrap();
        assert!(text.contains("Point to Submit button (bottom right)."));
        assert!(text.contains(r#"[{"point_2d": [x, y], "label": "<label>"}]"#));
        assert!(text.contains("return []"));
    }

    #[test]
    fn parses_point_bbox_empty_thinking_and_fences() {
        let adapter = Lfm3Vl2bAdapter;

        let res = adapter
            .parse_response(r#"<think>reasoning...</think>[{"point_2d":[500,250],"label":"btn"}]"#)
            .unwrap();
        assert_eq!(
            res,
            GroundingResult {
                found: true,
                point: Some(GroundingPoint { x: 0.5, y: 0.25 }),
                reason: Some("btn".to_string()),
            }
        );

        let res = adapter.parse_response("[]").unwrap();
        assert_eq!(
            res,
            GroundingResult {
                found: false,
                point: None,
                reason: Some("not found".to_string()),
            }
        );

        let res = adapter.parse_response(r#"{"point_2d":[100,200]}"#).unwrap();
        assert_eq!(
            res,
            GroundingResult {
                found: true,
                point: Some(GroundingPoint { x: 0.1, y: 0.2 }),
                reason: None,
            }
        );

        let res = adapter
            .parse_response("```json\n[{\"bbox_2d\":[200,400,600,800],\"label\":\"box\"}]\n```")
            .unwrap();
        assert_eq!(
            res,
            GroundingResult {
                found: true,
                point: Some(GroundingPoint { x: 0.4, y: 0.6 }),
                reason: Some("box".to_string()),
            }
        );

        assert!(adapter.parse_response(r#"[{"point_2d":[1001,500]}]"#).is_err());
        assert!(adapter.parse_response(r#"[{"point_2d":[-1,500]}]"#).is_err());
        assert!(adapter.parse_response(r#"[{"label":"missing coords"}]"#).is_err());
        assert!(adapter.parse_response("plain text").is_err());
    }
}
