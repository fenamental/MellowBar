// OpenAI-compatible client over WinHTTP.
//
// Supports both endpoint flavours the user asked for:
//   * POST {base}/chat/completions
//   * POST {base}/responses
//
// The client is also tool-aware: when `Config::agent` is set the tool
// definitions from `tools.rs` are sent and both API shapes can return
// `function_call` items. The actual agent loop lives in `agent.rs`; this file
// only builds requests and turns JSON into `Reply`.

use std::ffi::c_void;
use std::ptr::null_mut;

use serde_json::{json, Value};
use windows::core::PCWSTR;
use windows::Win32::Networking::WinHttp::*;

use crate::system::AiMode;
use crate::tools;

pub struct Config {
    pub base: String,
    pub key: String,
    pub model: String,
    pub mode: AiMode,
    pub system: String,
    /// Send tools and parse tool calls.
    pub agent: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ChatRole {
    User,
    Assistant,
    Tool,
}

#[derive(Clone, Debug, Default)]
pub struct ToolCall {
    /// The id used to answer the call (`call_...`).
    pub id: String,
    /// Responses output item id (`fc_...`). The API rejects a replayed
    /// `function_call` without it, so it is persisted with the call.
    pub item_id: String,
    pub name: String,
    /// Raw JSON arguments as returned by the model.
    pub arguments: String,
}

#[derive(Clone, Debug)]
pub struct ChatMsg {
    pub role: ChatRole,
    pub text: String,
    /// Set on an assistant turn that requested tools.
    pub tool_calls: Vec<ToolCall>,
    /// Set on a tool result: which call it answers.
    pub tool_call_id: String,
    pub tool_name: String,
    pub tool_ok: bool,
}

impl ChatMsg {
    pub fn user(text: impl Into<String>) -> Self {
        Self {
            role: ChatRole::User,
            text: text.into(),
            tool_calls: Vec::new(),
            tool_call_id: String::new(),
            tool_name: String::new(),
            tool_ok: true,
        }
    }

    pub fn assistant(text: impl Into<String>) -> Self {
        Self {
            role: ChatRole::Assistant,
            text: text.into(),
            tool_calls: Vec::new(),
            tool_call_id: String::new(),
            tool_name: String::new(),
            tool_ok: true,
        }
    }

    pub fn assistant_turn(text: impl Into<String>, calls: &[ToolCall]) -> Self {
        let mut msg = Self::assistant(text);
        msg.tool_calls = calls.to_vec();
        msg
    }

    pub fn tool_result(
        id: impl Into<String>,
        name: impl Into<String>,
        ok: bool,
        text: impl Into<String>,
    ) -> Self {
        Self {
            role: ChatRole::Tool,
            text: text.into(),
            tool_calls: Vec::new(),
            tool_call_id: id.into(),
            tool_name: name.into(),
            tool_ok: ok,
        }
    }

    /// Compact JSON used to persist a conversation.
    pub fn to_json(&self) -> Value {
        json!({
            "role": match self.role {
                ChatRole::User => "user",
                ChatRole::Assistant => "assistant",
                ChatRole::Tool => "tool",
            },
            "text": self.text,
            "tool_calls": self.tool_calls.iter().map(|c| json!({
                "id": c.id,
                "item_id": c.item_id,
                "name": c.name,
                "arguments": c.arguments,
            })).collect::<Vec<_>>(),
            "tool_call_id": self.tool_call_id,
            "tool_name": self.tool_name,
            "tool_ok": self.tool_ok,
        })
    }

    pub fn from_json(v: &Value) -> Option<Self> {
        let role = match v["role"].as_str()? {
            "user" => ChatRole::User,
            "assistant" => ChatRole::Assistant,
            "tool" => ChatRole::Tool,
            _ => return None,
        };
        let tool_calls = v["tool_calls"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|c| {
                        Some(ToolCall {
                            id: c["id"].as_str()?.to_string(),
                            item_id: c["item_id"].as_str().unwrap_or("").to_string(),
                            name: c["name"].as_str()?.to_string(),
                            arguments: c["arguments"].as_str().unwrap_or("{}").to_string(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(Self {
            role,
            text: v["text"].as_str().unwrap_or("").to_string(),
            tool_calls,
            tool_call_id: v["tool_call_id"].as_str().unwrap_or("").to_string(),
            tool_name: v["tool_name"].as_str().unwrap_or("").to_string(),
            tool_ok: v["tool_ok"].as_bool().unwrap_or(true),
        })
    }
}

pub enum Reply {
    Text(String),
    /// The model answered with text and/or asked for tools.
    Calls { text: String, calls: Vec<ToolCall> },
}

/// One API round-trip. The caller (agent loop) decides what to do with tools.
pub fn complete(cfg: &Config, history: &[ChatMsg]) -> Result<Reply, String> {
    let endpoint = endpoint_url(&cfg.base, cfg.mode);
    let (host, port, path, secure) = split_url(&endpoint)?;

    let body = match cfg.mode {
        AiMode::ChatCompletions => chat_body(cfg, history),
        AiMode::Responses => responses_body(cfg, history),
    };
    let body = serde_json::to_vec(&body).map_err(|e| format!("JSON: {e}"))?;

    let (status, text) = post(&host, port, &path, secure, &cfg.key, &body)?;
    if status >= 400 {
        return Err(api_error(&text, status));
    }
    match cfg.mode {
        AiMode::ChatCompletions => chat_reply(&text),
        AiMode::Responses => responses_reply(&text),
    }
}

fn chat_body(cfg: &Config, history: &[ChatMsg]) -> Value {
    let mut messages = Vec::new();
    if !cfg.system.trim().is_empty() {
        messages.push(json!({"role": "system", "content": cfg.system}));
    }
    for m in history {
        match m.role {
            ChatRole::User => messages.push(json!({"role": "user", "content": m.text})),
            ChatRole::Assistant => {
                // Without tools configured the API may reject a tool-call
                // turn, so fall back to its visible text (if any).
                if !cfg.agent {
                    if !m.text.trim().is_empty() {
                        messages.push(json!({"role": "assistant", "content": m.text}));
                    }
                    continue;
                }
                let mut v = json!({
                    "role": "assistant",
                    "content": if m.text.is_empty() { Value::Null } else { json!(m.text) },
                });
                if !m.tool_calls.is_empty() {
                    v["tool_calls"] = json!(m
                        .tool_calls
                        .iter()
                        .map(|c| json!({
                            "id": c.id,
                            "type": "function",
                            "function": {"name": c.name, "arguments": c.arguments},
                        }))
                        .collect::<Vec<_>>());
                }
                messages.push(v);
            }
            ChatRole::Tool => {
                if cfg.agent {
                    messages.push(json!({
                        "role": "tool",
                        "tool_call_id": m.tool_call_id,
                        "content": clip(&m.text, 12_000),
                    }));
                }
            }
        }
    }
    let mut body = json!({"model": cfg.model, "messages": messages});
    if cfg.agent {
        body["tools"] = json!(tools::defs()
            .iter()
            .map(|t| json!({
                "type": "function",
                "function": {
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.parameters,
                },
            }))
            .collect::<Vec<_>>());
        body["tool_choice"] = json!("auto");
    }
    body
}

fn responses_body(cfg: &Config, history: &[ChatMsg]) -> Value {
    let mut input = Vec::new();
    for m in history {
        match m.role {
            ChatRole::User => input.push(json!({"role": "user", "content": m.text})),
            ChatRole::Assistant => {
                if !m.text.is_empty() {
                    input.push(json!({"role": "assistant", "content": m.text}));
                }
                if cfg.agent {
                    for c in &m.tool_calls {
                        // The Responses API (notably tokenrouter) rejects a
                        // replayed function_call that has no output-item id.
                        // The result is still sent as function_call_output.
                        if c.item_id.is_empty() {
                            continue;
                        }
                        input.push(json!({
                            "type": "function_call",
                            "id": c.item_id,
                            "call_id": c.id,
                            "name": c.name,
                            "arguments": c.arguments,
                            "status": "completed",
                        }));
                    }
                }
            }
            ChatRole::Tool => {
                if cfg.agent {
                    input.push(json!({
                        "type": "function_call_output",
                        "call_id": m.tool_call_id,
                        "output": clip(&m.text, 12_000),
                    }));
                }
            }
        }
    }
    let mut body = json!({"model": cfg.model, "input": input});
    if !cfg.system.trim().is_empty() {
        body["instructions"] = json!(cfg.system);
    }
    if cfg.agent {
        body["tools"] = json!(tools::defs()
            .iter()
            .map(|t| json!({
                "type": "function",
                "name": t.name,
                "description": t.description,
                "parameters": t.parameters,
            }))
            .collect::<Vec<_>>());
    }
    body
}

fn endpoint_url(base: &str, mode: AiMode) -> String {
    let mut base = base.trim().trim_end_matches('/').to_string();
    if base.is_empty() {
        base = "https://api.openai.com/v1".to_string();
    }
    let leaf = match mode {
        AiMode::ChatCompletions => "chat/completions",
        AiMode::Responses => "responses",
    };
    if base.ends_with("/chat/completions") || base.ends_with("/responses") {
        return base;
    }
    // A bare host should still work like the OpenAI SDK default.
    let after_scheme = base
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(base.as_str());
    if !after_scheme.contains('/') {
        base.push_str("/v1");
    }
    format!("{base}/{leaf}")
}

/// Split an http(s) URL into host, port, request path and TLS flag.
fn split_url(url: &str) -> Result<(String, u16, String, bool), String> {
    let (secure, rest) = if let Some(rest) = url.strip_prefix("https://") {
        (true, rest)
    } else if let Some(rest) = url.strip_prefix("http://") {
        (false, rest)
    } else {
        return Err("Адрес API должен начинаться с https:// или http://".to_string());
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if authority.is_empty() {
        return Err("В адресе API нет хоста".to_string());
    }
    let (host, port) = if let Some((h, p)) = authority.rsplit_once(':') {
        if !h.is_empty() && p.chars().all(|c| c.is_ascii_digit()) {
            (
                h.to_string(),
                p.parse::<u16>()
                    .map_err(|_| "Неверный порт".to_string())?,
            )
        } else {
            (authority.to_string(), if secure { 443 } else { 80 })
        }
    } else {
        (authority.to_string(), if secure { 443 } else { 80 })
    };
    Ok((host, port, path.to_string(), secure))
}

struct Handle(*mut c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn win_err(what: &str) -> String {
    let e = std::io::Error::last_os_error();
    format!("{what}: {e}")
}

fn post(
    host: &str,
    port: u16,
    path: &str,
    secure: bool,
    key: &str,
    body: &[u8],
) -> Result<(u32, String), String> {
    let agent = wide("WinIsland/1.0");
    let host_w = wide(host);
    let path_w = wide(path);
    let verb_w = wide("POST");
    let headers = if key.trim().is_empty() {
        "Content-Type: application/json\r\n".to_string()
    } else {
        format!(
            "Content-Type: application/json\r\nAuthorization: Bearer {}\r\n",
            key.trim()
        )
    };
    // WinHttpSendRequest takes an explicit header length, so this string must
    // not include a terminating NUL (that makes the call fail with E_INVALIDARG).
    let headers_w: Vec<u16> = headers.encode_utf16().collect();

    unsafe {
        let session = Handle(WinHttpOpen(
            PCWSTR(agent.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ));
        if session.0.is_null() {
            return Err(win_err("WinHttpOpen"));
        }
        let _ = WinHttpSetTimeouts(session.0, 8000, 8000, 20000, 180000);

        let connect = Handle(WinHttpConnect(
            session.0,
            PCWSTR(host_w.as_ptr()),
            port,
            0,
        ));
        if connect.0.is_null() {
            return Err(win_err("WinHttpConnect"));
        }

        let flags = if secure {
            WINHTTP_FLAG_SECURE
        } else {
            WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let request = Handle(WinHttpOpenRequest(
            connect.0,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        ));
        if request.0.is_null() {
            return Err(win_err("WinHttpOpenRequest"));
        }

        WinHttpSendRequest(
            request.0,
            Some(&headers_w),
            Some(body.as_ptr() as *const c_void),
            body.len() as u32,
            body.len() as u32,
            0,
        )
        .map_err(|e| format!("WinHttpSendRequest: {e}"))?;
        WinHttpReceiveResponse(request.0, null_mut())
            .map_err(|e| format!("WinHttpReceiveResponse: {e}"))?;

        let mut status = 0u32;
        let mut len = std::mem::size_of::<u32>() as u32;
        let _ = WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut len,
            null_mut(),
        );

        let mut bytes = Vec::new();
        loop {
            let mut avail = 0u32;
            WinHttpQueryDataAvailable(request.0, &mut avail)
                .map_err(|e| format!("WinHttpQueryDataAvailable: {e}"))?;
            if avail == 0 {
                break;
            }
            let want = avail.min(64 * 1024) as usize;
            let mut chunk = vec![0u8; want];
            let mut read = 0u32;
            WinHttpReadData(
                request.0,
                chunk.as_mut_ptr() as *mut c_void,
                want as u32,
                &mut read,
            )
            .map_err(|e| format!("WinHttpReadData: {e}"))?;
            if read == 0 {
                break;
            }
            chunk.truncate(read as usize);
            bytes.extend_from_slice(&chunk);
            if bytes.len() > 16 * 1024 * 1024 {
                return Err("Ответ API слишком большой".to_string());
            }
        }
        Ok((status, String::from_utf8_lossy(&bytes).into_owned()))
    }
}

/// Small plain-text GET used by the VPN country badge. Kept public so system
/// integration can share the same WinHTTP setup without a second HTTP stack.
pub fn get_text(url: &str) -> Result<String, String> {
    let bytes = http_get(url, 64 * 1024)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Binary GET for small assets such as Discord avatars.
pub fn get_bytes(url: &str, max: usize) -> Result<Vec<u8>, String> {
    http_get(url, max)
}

fn http_get(url: &str, max: usize) -> Result<Vec<u8>, String> {
    let (host, port, path, secure) = split_url(url)?;
    let agent = wide("WinIsland/1.0");
    let host_w = wide(&host);
    let path_w = wide(&path);
    let verb_w = wide("GET");
    unsafe {
        let session = Handle(WinHttpOpen(
            PCWSTR(agent.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ));
        if session.0.is_null() {
            return Err(win_err("WinHttpOpen"));
        }
        let _ = WinHttpSetTimeouts(session.0, 2500, 2500, 4000, 6000);
        let connect = Handle(WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), port, 0));
        if connect.0.is_null() {
            return Err(win_err("WinHttpConnect"));
        }
        let flags = if secure {
            WINHTTP_FLAG_SECURE
        } else {
            WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let request = Handle(WinHttpOpenRequest(
            connect.0,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        ));
        if request.0.is_null() {
            return Err(win_err("WinHttpOpenRequest"));
        }
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)
            .map_err(|e| format!("WinHttpSendRequest: {e}"))?;
        WinHttpReceiveResponse(request.0, null_mut())
            .map_err(|e| format!("WinHttpReceiveResponse: {e}"))?;
        let mut status = 0u32;
        let mut len = std::mem::size_of::<u32>() as u32;
        let _ = WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut len,
            null_mut(),
        );
        let mut bytes = Vec::new();
        loop {
            let mut avail = 0u32;
            WinHttpQueryDataAvailable(request.0, &mut avail)
                .map_err(|e| format!("WinHttpQueryDataAvailable: {e}"))?;
            if avail == 0 {
                break;
            }
            let want = avail.min(4096) as usize;
            let mut chunk = vec![0u8; want];
            let mut read = 0u32;
            WinHttpReadData(
                request.0,
                chunk.as_mut_ptr() as *mut c_void,
                want as u32,
                &mut read,
            )
            .map_err(|e| format!("WinHttpReadData: {e}"))?;
            if read == 0 {
                break;
            }
            chunk.truncate(read as usize);
            bytes.extend_from_slice(&chunk);
            if bytes.len() > max {
                break;
            }
        }
        if status >= 400 {
            return Err(format!("HTTP {status}"));
        }
        Ok(bytes)
    }
}

fn api_error(text: &str, status: u32) -> String {
    if let Ok(v) = serde_json::from_str::<Value>(text) {
        if let Some(msg) = v["error"]["message"].as_str() {
            return format!("HTTP {status}: {}", clip(msg, 500));
        }
        if let Some(msg) = v["message"].as_str() {
            return format!("HTTP {status}: {}", clip(msg, 500));
        }
    }
    let short: String = text.chars().take(300).collect();
    if short.trim().is_empty() {
        format!("HTTP {status}")
    } else {
        format!("HTTP {status}: {short}")
    }
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push_str("\n… (обрезано)");
    out
}

fn content_text(content: &Value) -> Option<String> {
    if let Some(s) = content.as_str() {
        return Some(s.to_string());
    }
    // Some compatible servers return an array of content parts.
    if let Some(parts) = content.as_array() {
        let mut out = String::new();
        for part in parts {
            if let Some(s) = part["text"].as_str() {
                out.push_str(s);
            }
        }
        if !out.is_empty() {
            return Some(out);
        }
    }
    None
}

fn call_from_chat(v: &Value) -> Option<ToolCall> {
    let f = &v["function"];
    let name = f["name"].as_str().or_else(|| v["name"].as_str())?;
    let arguments = match &f["arguments"] {
        Value::String(s) => s.clone(),
        Value::Null => "{}".to_string(),
        other => other.to_string(),
    };
    Some(ToolCall {
        id: v["id"].as_str().unwrap_or("").to_string(),
        item_id: String::new(),
        name: name.to_string(),
        arguments,
    })
}

fn chat_reply(text: &str) -> Result<Reply, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| {
        let short: String = text.chars().take(200).collect();
        format!("Не JSON от API ({e}): {short}")
    })?;
    let msg = &v["choices"][0]["message"];
    let answer = content_text(&msg["content"])
        .or_else(|| v["choices"][0]["text"].as_str().map(str::to_string))
        .unwrap_or_default();
    let calls: Vec<ToolCall> = msg["tool_calls"]
        .as_array()
        .map(|a| a.iter().filter_map(call_from_chat).collect())
        .unwrap_or_default();
    if !calls.is_empty() {
        return Ok(Reply::Calls {
            text: answer,
            calls,
        });
    }
    if answer.trim().is_empty() {
        return Err("API вернул пустой ответ".to_string());
    }
    Ok(Reply::Text(answer.trim().to_string()))
}

fn responses_reply(text: &str) -> Result<Reply, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| {
        let short: String = text.chars().take(200).collect();
        format!("Не JSON от API ({e}): {short}")
    })?;
    let mut answer = String::new();
    let mut calls = Vec::new();
    if let Some(items) = v["output"].as_array() {
        for item in items {
            match item["type"].as_str().unwrap_or("") {
                "function_call" => {
                    let name = item["name"].as_str().unwrap_or("").to_string();
                    if !name.is_empty() {
                        // Spec says `arguments` is a JSON string, but some
                        // compatible servers return the object itself.
                        let arguments = match &item["arguments"] {
                            Value::String(s) => s.clone(),
                            Value::Null => "{}".to_string(),
                            other if other.is_object() || other.is_array() => other.to_string(),
                            _ => "{}".to_string(),
                        };
                        calls.push(ToolCall {
                            id: item["call_id"]
                                .as_str()
                                .or_else(|| item["id"].as_str())
                                .unwrap_or("")
                                .to_string(),
                            item_id: item["id"].as_str().unwrap_or("").to_string(),
                            name,
                            arguments,
                        });
                    }
                }
                _ => {
                    if let Some(parts) = item["content"].as_array() {
                        for part in parts {
                            if part["type"].as_str() == Some("output_text") {
                                if let Some(s) = part["text"].as_str() {
                                    answer.push_str(s);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    if answer.is_empty() {
        if let Some(s) = v["output_text"].as_str() {
            answer.push_str(s);
        }
    }
    if !calls.is_empty() {
        return Ok(Reply::Calls {
            text: answer,
            calls,
        });
    }
    if answer.trim().is_empty() {
        return Err("API вернул пустой ответ".to_string());
    }
    Ok(Reply::Text(answer.trim().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_endpoints_from_base() {
        assert_eq!(
            endpoint_url("https://api.openai.com", AiMode::ChatCompletions),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            endpoint_url("https://api.openai.com/v1/", AiMode::Responses),
            "https://api.openai.com/v1/responses"
        );
        assert_eq!(
            endpoint_url("http://localhost:1234/v1", AiMode::ChatCompletions),
            "http://localhost:1234/v1/chat/completions"
        );
        assert_eq!(
            endpoint_url(
                "https://proxy.example.com/v1/responses",
                AiMode::ChatCompletions
            ),
            "https://proxy.example.com/v1/responses"
        );
    }

    #[test]
    fn splits_https_url() {
        assert_eq!(
            split_url("https://api.openai.com/v1/chat/completions").unwrap(),
            (
                "api.openai.com".to_string(),
                443,
                "/v1/chat/completions".to_string(),
                true
            )
        );
        assert_eq!(
            split_url("http://127.0.0.1:8080/v1/responses").unwrap(),
            (
                "127.0.0.1".to_string(),
                8080,
                "/v1/responses".to_string(),
                false
            )
        );
        assert!(split_url("api.openai.com").is_err());
    }

    #[test]
    fn reads_both_api_shapes() {
        let text = r#"{"choices":[{"message":{"content":"привет"}}]}"#;
        match chat_reply(text).unwrap() {
            Reply::Text(t) => assert_eq!(t, "привет"),
            _ => panic!("expected text"),
        }

        let parts = r#"{"choices":[{"message":{"content":[{"text":"раз "},{"text":"два"}]}}]}"#;
        match chat_reply(parts).unwrap() {
            Reply::Text(t) => assert_eq!(t, "раз два"),
            _ => panic!("expected text"),
        }

        let responses = r#"{"output":[{"content":[{"type":"output_text","text":"ответ"}]}]}"#;
        match responses_reply(responses).unwrap() {
            Reply::Text(t) => assert_eq!(t, "ответ"),
            _ => panic!("expected text"),
        }
    }

    #[test]
    fn parses_tool_calls_from_both_apis() {
        let chat = r#"{"choices":[{"message":{"content":null,"tool_calls":[{"id":"c1","type":"function","function":{"name":"read_file","arguments":"{\"path\":\"a\"}"}}]}}]}"#;
        match chat_reply(chat).unwrap() {
            Reply::Calls { calls, .. } => {
                assert_eq!(calls.len(), 1);
                assert_eq!(calls[0].name, "read_file");
                assert_eq!(calls[0].arguments, r#"{"path":"a"}"#);
            }
            _ => panic!("expected calls"),
        }

        let responses = r#"{"output":[{"type":"function_call","call_id":"c2","name":"list_dir","arguments":"{}"}]}"#;
        match responses_reply(responses).unwrap() {
            Reply::Calls { calls, .. } => assert_eq!(calls[0].name, "list_dir"),
            _ => panic!("expected calls"),
        }

        // Some compatible servers send the arguments as an object and use
        // `id` instead of `call_id`.
        let object_args = r#"{"output":[{"type":"function_call","id":"fc_3","call_id":"c3","name":"read_file","arguments":{"path":"a"}}]}"#;
        match responses_reply(object_args).unwrap() {
            Reply::Calls { calls, .. } => {
                assert_eq!(calls[0].id, "c3");
                assert_eq!(calls[0].item_id, "fc_3");
                assert_eq!(calls[0].arguments, r#"{"path":"a"}"#);
            }
            _ => panic!("expected calls"),
        }
    }

    #[test]
    fn hides_tool_turns_when_agent_is_off() {
        let call = ToolCall {
            id: "c1".to_string(),
            item_id: "fc_1".to_string(),
            name: "read_file".to_string(),
            arguments: r#"{"path":"a"}"#.to_string(),
        };
        let history = vec![
            ChatMsg::user("привет"),
            ChatMsg::assistant_turn("", std::slice::from_ref(&call)),
            ChatMsg::tool_result("c1", "read_file", true, "данные"),
            ChatMsg::assistant("готово"),
        ];
        let base = || Config {
            base: "https://api.openai.com/v1".to_string(),
            key: "k".to_string(),
            model: "m".to_string(),
            mode: AiMode::ChatCompletions,
            system: String::new(),
            agent: false,
        };

        let body = chat_body(&base(), &history);
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 2);
        assert!(!body.to_string().contains("tool_calls"));
        assert!(!body.to_string().contains("\"role\":\"tool\""));

        let mut agent = base();
        agent.agent = true;
        let body = chat_body(&agent, &history);
        assert!(body["tools"].is_array());
        assert_eq!(body["messages"].as_array().unwrap().len(), 4);
        assert!(body.to_string().contains("\"role\":\"tool\""));
    }

    #[test]
    fn responses_replays_the_output_item_id() {
        let cfg = Config {
            base: "https://api.openai.com/v1".to_string(),
            key: "k".to_string(),
            model: "m".to_string(),
            mode: AiMode::Responses,
            system: String::new(),
            agent: true,
        };
        let call = ToolCall {
            id: "call_1".to_string(),
            item_id: "fc_1".to_string(),
            name: "list_dir".to_string(),
            arguments: r#"{"path":"."}"#.to_string(),
        };
        let history = vec![
            ChatMsg::user("что в папке?"),
            ChatMsg::assistant_turn("", std::slice::from_ref(&call)),
            ChatMsg::tool_result("call_1", "list_dir", true, "пустая"),
        ];
        let body = responses_body(&cfg, &history);
        let input = body["input"].as_array().unwrap();
        assert_eq!(input.len(), 3);
        assert_eq!(input[1]["type"], "function_call");
        assert_eq!(input[1]["id"], "fc_1");
        assert_eq!(input[1]["call_id"], "call_1");
        assert_eq!(input[1]["status"], "completed");
        assert_eq!(input[2]["type"], "function_call_output");
        assert_eq!(input[2]["call_id"], "call_1");

        // Conversations saved before item ids were persisted must not replay
        // a bare function_call: some servers reject that body.
        let mut old = call;
        old.item_id.clear();
        let history = vec![
            ChatMsg::user("что в папке?"),
            ChatMsg::assistant_turn("", std::slice::from_ref(&old)),
            ChatMsg::tool_result("call_1", "list_dir", true, "пустая"),
        ];
        let body = responses_body(&cfg, &history);
        let input = body["input"].as_array().unwrap();
        assert_eq!(input.len(), 2);
        assert!(input.iter().all(|v| v["type"] != "function_call"));
        assert_eq!(input[1]["type"], "function_call_output");
    }

    #[test]
    fn message_json_roundtrip() {
        let msg = ChatMsg::tool_result("id1", "read_file", false, "ошибка");
        let back = ChatMsg::from_json(&msg.to_json()).unwrap();
        assert_eq!(back.role, ChatRole::Tool);
        assert_eq!(back.tool_call_id, "id1");
        assert!(!back.tool_ok);
        assert_eq!(back.text, "ошибка");

        let turn = ChatMsg::assistant_turn(
            "",
            &[ToolCall {
                id: "call_9".to_string(),
                item_id: "fc_9".to_string(),
                name: "read_file".to_string(),
                arguments: "{}".to_string(),
            }],
        );
        let back = ChatMsg::from_json(&turn.to_json()).unwrap();
        assert_eq!(back.tool_calls.len(), 1);
        assert_eq!(back.tool_calls[0].id, "call_9");
        assert_eq!(back.tool_calls[0].item_id, "fc_9");
    }

    #[test]
    fn posts_to_a_local_openai_server() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.set_read_timeout(Some(std::time::Duration::from_secs(10)))
                .unwrap();
            let mut raw = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let n = s.read(&mut chunk).unwrap();
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&raw).to_string();
                if let Some(split) = text.find("\r\n\r\n") {
                    let head = &text[..split];
                    let len = head
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            if k.eq_ignore_ascii_case("content-length") {
                                v.trim().parse::<usize>().ok()
                            } else {
                                None
                            }
                        })
                        .unwrap_or(0);
                    if raw.len() >= split + 4 + len {
                        break;
                    }
                }
            }
            let request = String::from_utf8_lossy(&raw).to_string();
            assert!(request.starts_with("POST /v1/chat/completions "));
            assert!(request.contains("Authorization: Bearer test-key"));
            assert!(request.contains("\"model\":\"unit-test\""));
            assert!(request.contains("\"role\":\"user\""));
            let body = "{\"choices\":[{\"message\":{\"content\":\"ответ с сервера\"}}]}";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            s.write_all(response.as_bytes()).unwrap();
            s.flush().unwrap();
        });

        let cfg = Config {
            base: format!("http://127.0.0.1:{port}/v1"),
            key: "test-key".to_string(),
            model: "unit-test".to_string(),
            mode: AiMode::ChatCompletions,
            system: "system prompt".to_string(),
            agent: false,
        };
        let answer = complete(&cfg, &[ChatMsg::user("привет")]).unwrap();
        match answer {
            Reply::Text(t) => assert_eq!(t, "ответ с сервера"),
            _ => panic!("expected text"),
        }
        server.join().unwrap();
    }
}
