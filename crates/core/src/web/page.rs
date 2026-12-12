//! HTML/JSON rendering for the read-only share.
//!
//! The HTML page is deliberately minimal: no scripts, no external resources,
//! no links. Every dynamic value is HTML-escaped and message bodies are shown
//! in `<pre>` blocks so plain text can never become markup.

use super::share::{session_payload, ShareContent};

/// Execution-location label shown on the page and in JSON.
pub const EXECUTION_LOCATION: &str = "本机 · 只读";

/// Renders the share page.
pub fn render_session_html(content: &ShareContent) -> String {
    let title = if content.title.trim().is_empty() {
        "会话"
    } else {
        content.title.trim()
    };
    let mut html = String::with_capacity(4_096 + content.messages.len() * 128);
    html.push_str("<!doctype html>\n<html lang=\"zh-CN\">\n<head>\n");
    html.push_str("<meta charset=\"utf-8\">\n");
    html.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n");
    html.push_str("<meta name=\"referrer\" content=\"no-referrer\">\n");
    html.push_str(&format!(
        "<title>{} · WitCode 只读分享</title>\n",
        escape_html(title)
    ));
    html.push_str(
        "<style>\n\
         :root{color-scheme:light dark}\n\
         body{margin:0;font:15px/1.6 system-ui,-apple-system,'Segoe UI',sans-serif;background:#f7f7f8;color:#1d1d1f}\n\
         header{display:flex;gap:12px;align-items:center;flex-wrap:wrap;padding:16px 20px;background:#fff;border-bottom:1px solid #e5e5ea}\n\
         header strong{font-size:17px}\n\
         .badge{font-size:12px;padding:2px 8px;border-radius:999px;background:#ffe9d6;color:#8a3b00}\n\
         main{max-width:900px;margin:0 auto;padding:20px}\n\
         .meta{color:#6e6e73;font-size:13px;word-break:break-all}\n\
         .empty{color:#6e6e73}\n\
         article{margin:0 0 14px;padding:12px 14px;border-radius:10px;background:#fff;border:1px solid #e5e5ea}\n\
         .role{font-size:12px;font-weight:600;color:#6e6e73;margin-bottom:6px}\n\
         pre{margin:0;white-space:pre-wrap;word-break:break-word;font:inherit}\n\
         footer{max-width:900px;margin:0 auto;padding:0 20px 24px;color:#6e6e73;font-size:12px}\n\
         @media (prefers-color-scheme:dark){body{background:#111;color:#f2f2f7}header,article{background:#1c1c1e;border-color:#333}.meta,.role,footer,.empty{color:#a1a1a6}.badge{background:#3a2410;color:#ffb86b}}\n\
         </style>\n",
    );
    html.push_str("</head>\n<body>\n<header>");
    html.push_str(&format!("<strong>{}</strong>", escape_html(title)));
    html.push_str(&format!(
        "<span class=\"badge\">{}</span>",
        escape_html(EXECUTION_LOCATION)
    ));
    html.push_str("</header>\n<main>\n");
    html.push_str(&format!(
        "<p class=\"meta\">会话 {} · 状态 {} · 消息 {} · 最后序号 {}</p>\n",
        escape_html(&content.session_id),
        escape_html(status_label(&content.status)),
        content.messages.len(),
        content.last_seq,
    ));
    if !content.workspace.trim().is_empty() {
        html.push_str(&format!(
            "<p class=\"meta\">工作区 {}</p>\n",
            escape_html(&content.workspace)
        ));
    }

    if content.messages.is_empty() {
        html.push_str("<p class=\"empty\">（暂无消息）</p>\n");
    } else {
        html.push_str("<section class=\"messages\">\n");
        for (index, message) in content.messages.iter().enumerate() {
            html.push_str(&format!(
                "<article class=\"msg msg-{}\">\n<div class=\"role\">{}</div>\n<pre>{}</pre>\n</article>\n",
                index % 2,
                escape_html(role_label(&message.role)),
                escape_html(&message.content),
            ));
        }
        html.push_str("</section>\n");
    }

    html.push_str("</main>\n<footer>WitCode 只读分享：本页面不接受输入，不执行任何操作。</footer>\n</body>\n</html>\n");
    html
}

/// Renders the `/api/session` JSON payload.
pub fn render_session_json(content: &ShareContent) -> Vec<u8> {
    serde_json::to_vec(&session_payload(content)).unwrap_or_else(|_| b"{}".to_vec())
}

/// Escapes text for HTML text/attribute context.
pub fn escape_html(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            _ => escaped.push(character),
        }
    }
    escaped
}

fn role_label(role: &str) -> &str {
    match role {
        "user" => "用户",
        "assistant" => "助手",
        "tool" => "工具",
        other => other,
    }
}

fn status_label(status: &str) -> &str {
    match status {
        "idle" => "空闲",
        "running" => "运行中",
        "closed" => "已关闭",
        other => other,
    }
}
