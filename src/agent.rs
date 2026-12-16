// The agent loop: talk to the model, execute requested tools, repeat until the
// model produces a final answer. Runs on its own thread and reports progress
// through an `Event` channel; the UI never blocks on the network.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use crate::ai::{self, ChatMsg, Config, Reply, ToolCall};
use crate::tools;

/// A tool call the user has to confirm in the island.
#[derive(Clone, Debug)]
pub struct Approval {
    pub summary: String,
}

pub enum Event {
    /// One assistant turn. `calls` is non-empty when tools were requested.
    Assistant {
        text: String,
        calls: Vec<ToolCall>,
    },
    Tool {
        id: String,
        summary: String,
        ok: bool,
        text: String,
    },
    Approval(Approval),
    Error(String),
    Done,
}

/// Short human-readable label for a call, e.g. `read_file · src/main.rs`.
pub fn call_summary(name: &str, args: &Value) -> String {
    let s = |key: &str| args[key].as_str().unwrap_or("").trim().to_string();
    match name {
        "read_file" | "write_file" | "edit_file" | "create_dir" | "delete_path" => {
            format!("{name} · {}", s("path"))
        }
        "list_dir" | "search_files" | "find_files" => {
            let pat = if name == "list_dir" {
                s("path")
            } else {
                s("pattern")
            };
            format!("{name} · {pat}")
        }
        "run_command" => format!("run_command · {}", s("command")),
        _ => name.to_string(),
    }
}

/// System prompt additions that explain the tools and the sandbox.
pub fn agent_system_prompt(base: &str, workspace: &PathBuf) -> String {
    let extra = format!(
        "\n\nТы — агент внутри WinIsland на компьютере пользователя.\n\
         Рабочая папка: {}\n\
         Ты умеешь читать и править файлы, искать по проекту и запускать команды \
         через инструменты. Правила:\n\
         - Сначала изучи проект (list_dir, read_file, search_files), потом меняй.\n\
         - Для небольших правок используй edit_file, для новых файлов — write_file.\n\
         - Не выходи за пределы рабочей папки.\n\
         - Не запускай разрушительные команды без необходимости.\n\
         - После изменений, если возможно, проверь результат (cargo check/test и т.п.).\n\
         - Отвечай по-русски и кратко: что сделал, какие файлы затронуты, что проверить.",
        workspace.display()
    );
    let base = base.trim();
    if base.is_empty() {
        extra.trim_start().to_string()
    } else {
        format!("{base}{extra}")
    }
}

/// Execute the agent turn on a worker thread.
#[allow(clippy::too_many_arguments)]
pub fn run(
    cfg: Config,
    workspace: PathBuf,
    mut history: Vec<ChatMsg>,
    events: Sender<Event>,
    approvals: Receiver<bool>,
    ask_approval: bool,
    cancel: Arc<AtomicBool>,
) {
    let root = std::fs::canonicalize(&workspace).unwrap_or(workspace);
    let max_steps = 30usize;

    for step in 0..max_steps {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let reply = match ai::complete(&cfg, &history) {
            Ok(r) => r,
            Err(e) => {
                let _ = events.send(Event::Error(e));
                let _ = events.send(Event::Done);
                return;
            }
        };
        match reply {
            Reply::Text(text) => {
                let _ = events.send(Event::Assistant {
                    text,
                    calls: Vec::new(),
                });
                break;
            }
            Reply::Calls { text, calls } => {
                history.push(ChatMsg::assistant_turn(text.clone(), &calls));
                let _ = events.send(Event::Assistant {
                    text: text.clone(),
                    calls: calls.clone(),
                });

                for call in calls {
                    if cancel.load(Ordering::Relaxed) {
                        let _ = events.send(Event::Done);
                        return;
                    }
                    let args: Value = serde_json::from_str(&call.arguments)
                        .unwrap_or_else(|_| json!({}));
                    let summary = call_summary(&call.name, &args);
                    let mut denied = false;
                    if ask_approval {
                        if let Some(reason) = tools::approval_reason(&call.name, &args) {
                            let _ = events.send(Event::Approval(Approval {
                                summary: reason,
                            }));
                            match approvals.recv_timeout(Duration::from_secs(180)) {
                                Ok(true) => {}
                                _ => denied = true,
                            }
                        }
                    }
                    let outcome = if denied {
                        Err("Действие отклонено пользователем".to_string())
                    } else {
                        tools::run(&root, &call.name, &args)
                    };
                    let (ok, text) = match outcome {
                        Ok(text) => (true, text),
                        Err(err) => (false, format!("Ошибка: {err}")),
                    };
                    history.push(ChatMsg::tool_result(
                        call.id.clone(),
                        call.name.clone(),
                        ok,
                        text.clone(),
                    ));
                    let _ = events.send(Event::Tool {
                        id: call.id.clone(),
                        summary,
                        ok,
                        text,
                    });
                }
            }
        }
        if step + 1 == max_steps {
            let _ = events.send(Event::Error(
                "Слишком много шагов агента за один запрос".to_string(),
            ));
        }
    }
    let _ = events.send(Event::Done);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::AiMode;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc::channel;

    fn temp_workspace(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "island_agent_{tag}_{}_{}",
            std::process::id(),
            nanos
        ));
        let _ = std::fs::create_dir_all(&dir);
        std::fs::canonicalize(&dir).unwrap()
    }

    fn read_request(stream: &mut TcpStream) -> String {
        let mut raw = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = stream.read(&mut chunk).unwrap();
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&chunk[..n]);
            let text = String::from_utf8_lossy(&raw).to_string();
            if let Some(split) = text.find("\r\n\r\n") {
                let len = text[..split]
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
        String::from_utf8_lossy(&raw).into_owned()
    }

    fn respond(stream: &mut TcpStream, body: &str) {
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        stream.write_all(response.as_bytes()).unwrap();
    }

    fn cfg(port: u16) -> Config {
        Config {
            base: format!("http://127.0.0.1:{port}/v1"),
            key: "test".to_string(),
            model: "test".to_string(),
            mode: AiMode::ChatCompletions,
            system: String::new(),
            agent: true,
        }
    }

    #[test]
    fn executes_a_tool_and_returns_the_final_answer() {
        let root = temp_workspace("ok");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut first, _) = listener.accept().unwrap();
            let request = read_request(&mut first);
            assert!(request.contains("\"name\":\"write_file\""), "{request}");
            respond(
                &mut first,
                r#"{"choices":[{"message":{"content":null,"tool_calls":[{"id":"c1","type":"function","function":{"name":"write_file","arguments":"{\"path\":\"note.txt\",\"content\":\"привет\"}"}}]}}]}"#,
            );

            let (mut second, _) = listener.accept().unwrap();
            let request = read_request(&mut second);
            assert!(request.contains("\"role\":\"tool\""), "{request}");
            assert!(request.contains("привет"), "{request}");
            respond(
                &mut second,
                r#"{"choices":[{"message":{"content":"Готово, файл создан"}}]}"#,
            );
        });

        let (etx, erx) = channel();
        let (_atx, arx) = channel();
        run(
            cfg(port),
            root.clone(),
            vec![ChatMsg::user("создай note.txt")],
            etx,
            arx,
            false,
            Arc::new(AtomicBool::new(false)),
        );
        server.join().unwrap();

        let mut tool_ok = false;
        let mut answer = String::new();
        let mut done = false;
        for event in erx.try_iter() {
            match event {
                Event::Tool { ok, text, .. } => {
                    tool_ok = ok;
                    assert!(text.contains("note.txt"));
                }
                Event::Assistant { text, .. } => answer = text,
                Event::Done => done = true,
                Event::Error(e) => panic!("agent error: {e}"),
                Event::Approval(_) => panic!("unexpected approval"),
            }
        }
        assert!(tool_ok);
        assert!(done);
        assert_eq!(answer, "Готово, файл создан");
        assert_eq!(
            std::fs::read_to_string(root.join("note.txt")).unwrap(),
            "привет"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn denied_tool_stays_untouched_and_is_reported() {
        let root = temp_workspace("deny");
        std::fs::write(root.join("keep.txt"), "важное").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut first, _) = listener.accept().unwrap();
            let request = read_request(&mut first);
            assert!(request.contains("\"name\":\"delete_path\""), "{request}");
            respond(
                &mut first,
                r#"{"choices":[{"message":{"content":null,"tool_calls":[{"id":"c2","type":"function","function":{"name":"delete_path","arguments":"{\"path\":\"keep.txt\"}"}}]}}]}"#,
            );

            let (mut second, _) = listener.accept().unwrap();
            let request = read_request(&mut second);
            assert!(request.contains("отклонено"), "{request}");
            respond(
                &mut second,
                r#"{"choices":[{"message":{"content":"Хорошо, ничего не трогаю"}}]}"#,
            );
        });

        let (etx, erx) = channel();
        let (atx, arx) = channel();
        // Answer the approval request immediately with "deny".
        atx.send(false).unwrap();
        run(
            cfg(port),
            root.clone(),
            vec![ChatMsg::user("удали keep.txt")],
            etx,
            arx,
            true,
            Arc::new(AtomicBool::new(false)),
        );
        server.join().unwrap();

        let mut saw_approval = false;
        let mut denied = false;
        for event in erx.try_iter() {
            match event {
                Event::Approval(a) => {
                    saw_approval = true;
                    assert!(a.summary.contains("keep.txt"));
                }
                Event::Tool { ok, .. } => denied = !ok,
                Event::Error(e) => panic!("agent error: {e}"),
                _ => {}
            }
        }
        assert!(saw_approval);
        assert!(denied);
        assert_eq!(
            std::fs::read_to_string(root.join("keep.txt")).unwrap(),
            "важное"
        );
        let _ = std::fs::remove_dir_all(root);
    }
}
