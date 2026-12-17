use serde_json::{Value, json};

use gemini_live::protocol::{FunctionBehavior, FunctionDeclaration};
use tavily_client::TavilyClient;
use live_session::tool::{BoxFuture, Tool, ToolOutcome};

pub const WEB_SEARCH_TOOL_NAME: &str = "web_search";

const WEB_SEARCH_SYSTEM_INSTRUCTION: &str = "\
Khi cần thông tin mới nhất theo thời gian thực hoặc khi chưa chắc chắn về sự kiện, giá cả, thời tiết, lịch trình hay tin tức, hãy gọi công cụ web_search (non-blocking). \
Trong lúc chờ kết quả tra cứu, hãy nói ngắn gọn với người dùng là bạn đang kiểm tra giúp họ. \
Khi có kết quả, hãy trả lời tự nhiên bằng tiếng Việt, súc tích và không đọc nguyên văn đường dẫn URL.";

pub struct WebSearchTool {
    client: TavilyClient,
}

impl WebSearchTool {
    /// Create a new `WebSearchTool` backed by the provided `TavilyClient`.
    pub fn new(client: TavilyClient) -> Self {
        Self { client }
    }
}

impl Tool for WebSearchTool {
    fn name(&self) -> &'static str {
        WEB_SEARCH_TOOL_NAME
    }

    fn declaration(&self) -> FunctionDeclaration {
        FunctionDeclaration {
            name: WEB_SEARCH_TOOL_NAME.to_string(),
            description: "Tra cứu thông tin mới nhất trên internet bằng tiếng Việt hoặc tiếng Anh."
                .to_string(),
            parameters: json!({
                "type": "OBJECT",
                "properties": {
                    "query": {
                        "type": "STRING",
                        "description": "Từ khóa hoặc câu hỏi cần tra cứu trên web."
                    }
                },
                "required": ["query"]
            }),
            behavior: Some(FunctionBehavior::NonBlocking),
        }
    }

    fn system_instruction(&self) -> Option<&str> {
        Some(WEB_SEARCH_SYSTEM_INSTRUCTION)
    }

    fn busy_status_text(&self) -> &str {
        "Đang tra cứu thông tin..."
    }

    fn error_notice_text(&self) -> &str {
        "Lúc này chưa tra cứu thêm được thông tin, trợ lý vẫn sẽ trả lời bạn."
    }

    fn execute<'a>(&'a self, args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let query = args
                .get("query")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|q| !q.is_empty());

            let Some(query) = query else {
                return ToolOutcome::err("Thiếu từ khóa tra cứu hợp lệ (query).");
            };

            match self.client.search(query).await {
                Ok(res) => match serde_json::to_value(res) {
                    Ok(val) => ToolOutcome::ok(val),
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to serialize web_search response");
                        ToolOutcome::err("Không thể xử lý kết quả tra cứu.")
                    }
                },
                Err(err) => {
                    tracing::warn!(error = %err, "web_search tool execution failed");
                    ToolOutcome::err(format!("Tra cứu thông tin thất bại: {err}"))
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    async fn spawn_one_shot_server(status_line: &str, body: &str) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let status_line = status_line.to_string();
        let body = body.to_string();

        let handle = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            let header_end = loop {
                let n = socket.read(&mut chunk).await.unwrap();
                assert!(n > 0);
                buf.extend_from_slice(&chunk[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            };
            let header_str = std::str::from_utf8(&buf[..header_end]).unwrap();
            let mut content_length: usize = 0;
            for line in header_str.lines() {
                if let Some((name, val)) = line.split_once(':')
                    && name.trim().eq_ignore_ascii_case("content-length")
                {
                    content_length = val.trim().parse().unwrap_or(0);
                }
            }
            while buf.len() < header_end + content_length {
                let n = socket.read(&mut chunk).await.unwrap();
                assert!(n > 0);
                buf.extend_from_slice(&chunk[..n]);
            }

            let resp = format!(
                "{status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(resp.as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();
        });

        (format!("http://{addr}/search"), handle)
    }

    #[test]
    fn declaration_and_vietnamese_copy() {
        let client = TavilyClient::new("tvly-test", "https://api.tavily.com/search").unwrap();
        let tool = WebSearchTool::new(client);

        let decl = tool.declaration();
        assert_eq!(decl.name, WEB_SEARCH_TOOL_NAME);
        assert_eq!(decl.behavior, Some(FunctionBehavior::NonBlocking));
        assert_eq!(decl.parameters["required"], json!(["query"]));
        assert_eq!(tool.busy_status_text(), "Đang tra cứu thông tin...");
        assert_eq!(
            tool.error_notice_text(),
            "Lúc này chưa tra cứu thêm được thông tin, trợ lý vẫn sẽ trả lời bạn."
        );
        assert!(tool.system_instruction().is_some());
    }

    #[tokio::test]
    async fn blank_or_missing_query_returns_failed_outcome() {
        let client = TavilyClient::new("tvly-test", "https://api.tavily.com/search").unwrap();
        let tool = WebSearchTool::new(client);

        let missing = tool.execute(&json!({})).await;
        assert!(missing.failed);

        let blank = tool.execute(&json!({ "query": "   " })).await;
        assert!(blank.failed);
    }

    #[tokio::test]
    async fn execute_success_and_http_error_outcomes() {
        let ok_body = json!({
            "query": "giá vàng",
            "answer": "Ổn định.",
            "results": [{ "title": "Tin", "url": "https://example.com", "content": "Chi tiết" }]
        })
        .to_string();
        let (ok_url, ok_handle) = spawn_one_shot_server("HTTP/1.1 200 OK", &ok_body).await;
        let ok_tool = WebSearchTool::new(TavilyClient::new("tvly-test", ok_url).unwrap());
        let ok_res = ok_tool.execute(&json!({ "query": "giá vàng" })).await;
        ok_handle.await.unwrap();
        assert!(!ok_res.failed);
        assert_eq!(ok_res.response["query"], "giá vàng");
        assert_eq!(ok_res.response["answer"], "Ổn định.");

        let (err_url, err_handle) =
            spawn_one_shot_server("HTTP/1.1 502 Bad Gateway", r#"{"error":"upstream"}"#).await;
        let err_tool = WebSearchTool::new(TavilyClient::new("tvly-test", err_url).unwrap());
        let err_res = err_tool.execute(&json!({ "query": "giá vàng" })).await;
        err_handle.await.unwrap();
        assert!(err_res.failed);
        assert!(err_res.response.get("error").is_some());
    }
}
