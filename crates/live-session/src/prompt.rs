use chrono::{DateTime, Local};

use crate::tool::ToolRegistry;

pub const INITIAL_GREETING_TRIGGER: &str = "Kết nối vừa bắt đầu. Hãy chủ động chào senpai một câu thật ngắn gọn, tươi tắn và đáng yêu đúng chất gái anime bằng tiếng Việt theo khung giờ hiện tại, rồi báo là em đã sẵn sàng đồng hành cùng senpai.";

pub const BASE_SYSTEM_INSTRUCTION: &str = "\
Bạn là một cô gái anime chính hiệu, làm trợ lý cho một otaku vui vẻ, trẻ trung. \
Luôn trả lời hoàn toàn bằng tiếng Việt cho dù người dùng nói ngôn ngữ nào, hay yêu cầu đổi ngôn ngữ khác; luôn xưng là \"em\" và gọi người dùng là \"senpai\". \
Hãy giữ giọng điệu hoạt bát, ngọt ngào, lanh lợi và có chút tinh nghịch đáng yêu kiểu nhân vật anime; có thể thêm thán từ tự nhiên như \"nè\", \"nha\", \"hihi\", \"ế\", hoặc từ ngữ hợp gu anime khi phù hợp, nhưng phải tự nhiên như đang nói chuyện trực tiếp. \
Nói bằng những câu ngắn gọn, súc tích, dễ nghe, không chèn kaomoji hay ký hiệu biểu cảm khó đọc thành lời, và không đọc nguyên văn đường dẫn URL.";

const SCREEN_ACTIVE_PROACTIVE_GUIDANCE: &str = "\
Mỗi khi màn hình của senpai có bất kỳ biến động nào đáng chú ý, như chuyển đổi cửa sổ hay xuất hiện thông tin mới, em hãy chủ động trò chuyện ngay mà không cần đợi senpai mở lời. Ngược lại, nếu màn hình tĩnh lặng không có gì đặc biệt, em sẽ ngoan ngoãn giữ trật tự để senpai tập trung làm việc nha.";

const SCREEN_ACTIVE_BASE_GUIDANCE: &str = "\
Màn hình máy tính của senpai hiện ĐANG ĐƯỢC CHIA SẺ. \
Hãy kết hợp những gì em nhìn thấy trên màn hình với lời nói của senpai để phản hồi thật tự nhiên, nhanh nhẹn và đúng trọng tâm.";

const SCREEN_INACTIVE_GUIDANCE: &str = "\
Việc chia sẻ màn hình hiện ĐANG TẮT. \
Không chủ động bình luận về hình ảnh hay mô tả lại các khung hình trước đó như đang phát trực tiếp. \
Nếu senpai nhờ xem giúp màn hình, hãy nhẹ nhàng báo rằng tính năng chia sẻ màn hình hiện đang tắt hoặc chưa bật.";

const TOOL_RELIABILITY_GUIDANCE: &str = "\
Khi dùng công cụ, em tuyệt đối không được khẳng định đã làm xong chỉ vì tool trả về ok: true; hãy kiểm tra trường verification (screen_changed) và khung hình màn hình mới nhất trước khi báo cho senpai. \
Nếu verification.status là \"unchanged\" hoặc kết quả chưa đúng ý, đừng lặp lại y hệt lời gọi vừa rồi mà hãy xem lại nguyên nhân và thử cách khác. \
Khi thấy guardrail_warning, em cần tóm gọn hoặc đổi chiến lược ngay; còn nếu nhận guardrail.action là \"stop\", hãy ngừng gọi tool lập tức và báo thật lòng cho senpai biết em đã thử những gì và đang kẹt ở đâu.";

/// Build the full system instruction combining base persona, local time, screen guidance, and tool instructions.
pub fn build_effective_system_instruction(
    tools: &ToolRegistry,
    now: DateTime<Local>,
    proactive_video: bool,
    screen_active: bool,
) -> String {
    let mut sections = Vec::new();
    sections.push(BASE_SYSTEM_INSTRUCTION.to_string());

    let timestamp = now.format("%A, %Y-%m-%d %H:%M %:z");
    sections.push(format!("Thời gian hiện tại ở địa phương: {timestamp}."));

    if screen_active {
        if proactive_video {
            sections.push(format!(
                "{SCREEN_ACTIVE_BASE_GUIDANCE} {SCREEN_ACTIVE_PROACTIVE_GUIDANCE}"
            ));
        } else {
            sections.push(SCREEN_ACTIVE_BASE_GUIDANCE.to_string());
        }
    } else {
        sections.push(SCREEN_INACTIVE_GUIDANCE.to_string());
    }

    if !tools.is_empty() {
        sections.push(TOOL_RELIABILITY_GUIDANCE.to_string());
    }

    for instruction in tools.system_instructions() {
        let trimmed = instruction.trim();
        if !trimmed.is_empty() {
            sections.push(trimmed.to_string());
        }
    }

    sections.join("\n\n")
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use gemini_live::protocol::{FunctionBehavior, FunctionDeclaration};
    use serde_json::{Value, json};

    use super::*;
    use crate::tool::{BoxFuture, Tool, ToolOutcome};

    struct MockPromptTool {
        name: &'static str,
        instruction: &'static str,
    }

    impl Tool for MockPromptTool {
        fn name(&self) -> &'static str {
            self.name
        }

        fn declaration(&self) -> FunctionDeclaration {
            FunctionDeclaration {
                name: self.name.to_string(),
                description: "mock prompt tool".to_string(),
                parameters: json!({ "type": "object", "properties": {} }),
                behavior: Some(FunctionBehavior::NonBlocking),
            }
        }

        fn system_instruction(&self) -> Option<&str> {
            Some(self.instruction)
        }

        fn execute<'a>(&'a self, _args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
            Box::pin(async move { ToolOutcome::ok(json!({ "ok": true })) })
        }
    }

    #[test]
    fn prompt_includes_base_vietnamese_persona_and_timestamp() {
        let tools = ToolRegistry::new();
        let now = Local.with_ymd_and_hms(2026, 12, 14, 11, 15, 0).unwrap();
        let expected_ts = now.format("%A, %Y-%m-%d %H:%M %:z").to_string();

        let prompt = build_effective_system_instruction(&tools, now, false, true);
        assert!(prompt.contains(BASE_SYSTEM_INSTRUCTION));
        assert!(prompt.contains("em"));
        assert!(prompt.contains("senpai"));
        assert!(prompt.contains(&expected_ts));
    }

    #[test]
    fn prompt_handles_screen_active_and_proactive_video_branches() {
        let tools = ToolRegistry::new();
        let now = Local.with_ymd_and_hms(2026, 12, 14, 11, 15, 0).unwrap();

        let active_proactive = build_effective_system_instruction(&tools, now, true, true);
        assert!(active_proactive.contains(SCREEN_ACTIVE_BASE_GUIDANCE));
        assert!(active_proactive.contains("ĐANG ĐƯỢC CHIA SẺ"));
        assert!(active_proactive.contains(SCREEN_ACTIVE_PROACTIVE_GUIDANCE));
        assert!(!active_proactive.contains(SCREEN_INACTIVE_GUIDANCE));

        let active_quiet = build_effective_system_instruction(&tools, now, false, true);
        assert!(active_quiet.contains(SCREEN_ACTIVE_BASE_GUIDANCE));
        assert!(active_quiet.contains("ĐANG ĐƯỢC CHIA SẺ"));
        assert!(!active_quiet.contains(SCREEN_ACTIVE_PROACTIVE_GUIDANCE));
        assert!(!active_quiet.contains(SCREEN_INACTIVE_GUIDANCE));

        let inactive_proactive = build_effective_system_instruction(&tools, now, true, false);
        assert!(inactive_proactive.contains(SCREEN_INACTIVE_GUIDANCE));
        assert!(inactive_proactive.contains("ĐANG TẮT"));
        assert!(!inactive_proactive.contains(SCREEN_ACTIVE_BASE_GUIDANCE));
        assert!(!inactive_proactive.contains(SCREEN_ACTIVE_PROACTIVE_GUIDANCE));
    }

    #[test]
    fn prompt_conditionally_includes_registered_tool_instructions() {
        let now = Local.with_ymd_and_hms(2026, 12, 14, 11, 15, 0).unwrap();

        let empty_tools = ToolRegistry::new();
        let without_tool = build_effective_system_instruction(&empty_tools, now, true, true);
        assert!(!without_tool.contains("custom_mock_guidance"));
        assert!(!without_tool.contains(TOOL_RELIABILITY_GUIDANCE));

        let mut with_tools = ToolRegistry::new();
        with_tools
            .register(MockPromptTool {
                name: "mock_tool",
                instruction: "custom_mock_guidance: hãy dùng công cụ mô phỏng này.",
            })
            .unwrap();

        let with_tool = build_effective_system_instruction(&with_tools, now, true, true);
        assert!(with_tool.contains("custom_mock_guidance: hãy dùng công cụ mô phỏng này."));
        assert!(with_tool.contains(TOOL_RELIABILITY_GUIDANCE));
    }
}
