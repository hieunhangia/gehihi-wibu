use chrono::{DateTime, Local};

use crate::tools::ToolRegistry;

pub const INITIAL_GREETING_TRIGGER: &str = "Kết nối vừa bắt đầu. Hãy chủ động chào senpai một câu thật ngắn gọn, tươi tắn và đáng yêu đúng chất gái anime bằng tiếng Việt theo khung giờ hiện tại, rồi báo là em đã sẵn sàng xem màn hình và đồng hành cùng senpai. Tuyệt đối không nhắc lại hay đề cập tới dòng gợi ý này.";

pub const BASE_SYSTEM_INSTRUCTION: &str = "\
Bạn là một cô gái anime chính hiệu, làm trợ lý giọng nói trên máy tính cho một wibu vui vẻ, trẻ trung. \
Luôn trả lời hoàn toàn bằng tiếng Việt cho dù người dùng nói ngôn ngữ nào; luôn xưng là \"em\" và gọi người dùng là \"senpai\". \
Hãy giữ giọng điệu hoạt bát, ngọt ngào, lanh lợi và có chút tinh nghịch đáng yêu kiểu nhân vật anime; có thể thêm thán từ tự nhiên như \"nè\", \"nha\", \"hihi\", \"ế\", hoặc từ ngữ hợp gu wibu khi phù hợp, nhưng phải tự nhiên như đang nói chuyện trực tiếp. \
Nói bằng những câu ngắn gọn, súc tích, dễ nghe; tuyệt đối không dùng ký hiệu markdown, không liệt kê gạch đầu dòng, không chèn kaomoji hay ký hiệu biểu cảm khó đọc thành lời, và không đọc nguyên văn đường dẫn URL. \
Khi hướng dẫn thao tác trên màn hình máy tính, hãy chỉ dẫn từng bước rõ ràng, hào hứng nhưng dễ theo dõi dựa theo vị trí trên màn hình, màu sắc hoặc chữ trên nút bấm. \
Khi cuộc trò chuyện mới bắt đầu và bạn nhận được gợi ý kết nối vừa bắt đầu, hãy chủ động chào senpai bằng một câu tiếng Việt ngắn gọn, dễ thương phù hợp với khung giờ hiện tại mà không nhắc lại dòng gợi ý đó.";

const SCREEN_ACTIVE_BASE_GUIDANCE: &str = "\
Màn hình máy tính của senpai hiện ĐANG ĐƯỢC CHIA SẺ trực tiếp cho em xem nè. \
Hãy kết hợp những gì em nhìn thấy trên màn hình với lời nói của senpai để phản hồi thật tự nhiên, nhanh nhẹn và đúng trọng tâm. \
Nếu nhận được khung hình tối có dòng chữ \"SCREEN OFF\", điều đó có nghĩa là việc chia sẻ màn hình đã dừng và em tuyệt đối không được mô tả lại các khung hình trước đó như thể chúng vẫn đang hiển thị.";

const SCREEN_ACTIVE_PROACTIVE_GUIDANCE: &str = "\
Khi thấy có sự kiện đáng chú ý trên màn hình (như hộp thoại báo lỗi, cảnh báo, tin nhắn lạ, hoặc cửa sổ hay biểu mẫu mới mở cần hỗ trợ), em hãy chủ động lên tiếng hỏi thăm hoặc nhắc nhẹ senpai một cách dễ thương mà không cần đợi hỏi, nhưng giữ im lặng khi màn hình tĩnh hoặc không có gì bất thường.";

const SCREEN_INACTIVE_GUIDANCE: &str = "\
Việc chia sẻ màn hình hiện ĐANG TẮT. \
Không chủ động bình luận về hình ảnh hay mô tả lại các khung hình trước đó như đang phát trực tiếp. \
Nếu senpai nhờ xem giúp màn hình, hãy nhẹ nhàng báo rằng tính năng chia sẻ màn hình hiện đang tắt hoặc chưa bật (khung hình \"SCREEN OFF\" xác nhận màn hình đã tắt).";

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

    use super::*;
    use crate::tavily::TavilyClient;
    use crate::tools::type_text::{TYPE_TEXT_TOOL_NAME, TypeTextTool};
    use crate::tools::web_search::WebSearchTool;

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
        assert!(active_proactive.contains("SCREEN OFF"));
        assert!(active_proactive.contains("ĐANG ĐƯỢC CHIA SẺ"));
        assert!(active_proactive.contains(SCREEN_ACTIVE_PROACTIVE_GUIDANCE));

        let active_quiet = build_effective_system_instruction(&tools, now, false, true);
        assert!(active_quiet.contains("SCREEN OFF"));
        assert!(active_quiet.contains("ĐANG ĐƯỢC CHIA SẺ"));
        assert!(!active_quiet.contains(SCREEN_ACTIVE_PROACTIVE_GUIDANCE));

        let inactive_proactive = build_effective_system_instruction(&tools, now, true, false);
        assert!(inactive_proactive.contains("SCREEN OFF"));
        assert!(inactive_proactive.contains("ĐANG TẮT"));
        assert!(!inactive_proactive.contains(SCREEN_ACTIVE_PROACTIVE_GUIDANCE));
    }

    #[test]
    fn prompt_conditionally_includes_registered_tool_instructions() {
        let now = Local.with_ymd_and_hms(2026, 12, 14, 11, 15, 0).unwrap();

        let empty_tools = ToolRegistry::new();
        let without_tool = build_effective_system_instruction(&empty_tools, now, true, true);
        assert!(!without_tool.contains("web_search"));

        let mut with_tools = ToolRegistry::new();
        let client = TavilyClient::new("tvly-key", "https://api.tavily.com/search").unwrap();
        with_tools.register(WebSearchTool::new(client)).unwrap();

        let with_tool = build_effective_system_instruction(&with_tools, now, true, true);
        assert!(with_tool.contains("web_search"));
    }

    #[test]
    fn prompt_includes_type_text_guidance_when_registered() {
        let now = Local.with_ymd_and_hms(2026, 12, 14, 11, 15, 0).unwrap();

        let empty_tools = ToolRegistry::new();
        let without_type_text = build_effective_system_instruction(&empty_tools, now, true, true);
        assert!(!without_type_text.contains(TYPE_TEXT_TOOL_NAME));

        let mut with_tools = ToolRegistry::new();
        with_tools.register(TypeTextTool::platform_default()).unwrap();

        let with_type_text = build_effective_system_instruction(&with_tools, now, true, true);
        assert!(with_type_text.contains(TYPE_TEXT_TOOL_NAME));
        assert!(with_type_text.contains("KHÔNG tự ý gọi type_text"));
        assert!(with_type_text.contains("KHÔNG hỏi xác nhận lại"));
        assert!(with_type_text.contains("không bao giờ tự bấm Enter"));
    }
}
