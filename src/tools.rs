// Filesystem and shell tools for the island assistant.
//
// The model never touches the disk directly: every call goes through
// `run`, which resolves paths inside one workspace root and reports plain
// text. Dangerous operations (`run_command`, `delete_path`) are additionally
// flagged by `approval_reason` so the UI can ask the user first.

use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

pub struct ToolDef {
    pub name: &'static str,
    pub description: &'static str,
    pub parameters: Value,
}

fn param(kind: &str, desc: &str) -> Value {
    json!({"type": kind, "description": desc})
}

pub fn defs() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "list_dir",
            description: "List files and folders inside a directory of the workspace.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": param("string", "Directory relative to the workspace root. Default \".\".")
                }
            }),
        },
        ToolDef {
            name: "read_file",
            description: "Read a UTF-8 text file with line numbers. Use start_line/end_line to page through big files.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": param("string", "File path relative to the workspace root."),
                    "start_line": param("integer", "First line, 1-based. Default 1."),
                    "end_line": param("integer", "Last line, inclusive. Default start_line + 399.")
                },
                "required": ["path"]
            }),
        },
        ToolDef {
            name: "write_file",
            description: "Create or overwrite a UTF-8 text file. Creates parent folders automatically.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": param("string", "File path relative to the workspace root."),
                    "content": param("string", "Full new file content.")
                },
                "required": ["path", "content"]
            }),
        },
        ToolDef {
            name: "edit_file",
            description: "Replace an exact substring in a text file. Prefer this over write_file for small changes. Fails if old_string is not found or is ambiguous.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": param("string", "File path relative to the workspace root."),
                    "old_string": param("string", "Exact text to replace, including indentation."),
                    "new_string": param("string", "Replacement text."),
                    "replace_all": param("boolean", "Replace every occurrence instead of exactly one. Default false.")
                },
                "required": ["path", "old_string", "new_string"]
            }),
        },
        ToolDef {
            name: "create_dir",
            description: "Create a directory (and missing parents) inside the workspace.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": param("string", "Directory path relative to the workspace root.")
                },
                "required": ["path"]
            }),
        },
        ToolDef {
            name: "delete_path",
            description: "Delete a file or an empty directory inside the workspace. Requires user approval.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": param("string", "Path relative to the workspace root.")
                },
                "required": ["path"]
            }),
        },
        ToolDef {
            name: "search_files",
            description: "Search for a literal text snippet in text files under a directory. Returns path:line matches.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "pattern": param("string", "Text to search for (case-insensitive)."),
                    "path": param("string", "Directory to search. Default \".\"."),
                    "glob": param("string", "Optional file-name filter such as \"*.rs\".")
                },
                "required": ["pattern"]
            }),
        },
        ToolDef {
            name: "find_files",
            description: "Find files by a wildcard name or relative path, e.g. \"*.toml\" or \"src/**/mod.rs\".",
            parameters: json!({
                "type": "object",
                "properties": {
                    "pattern": param("string", "Wildcard pattern matched against the relative path."),
                    "path": param("string", "Directory to start from. Default \".\".")
                },
                "required": ["pattern"]
            }),
        },
        ToolDef {
            name: "run_command",
            description: "Run a shell command with cmd.exe inside the workspace and return its output. Requires user approval unless auto-approved in settings.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": param("string", "Command line, e.g. \"cargo test\"."),
                    "cwd": param("string", "Working directory relative to the workspace root. Default \".\"."),
                    "timeout_secs": param("integer", "Timeout in seconds, 1..120. Default 60.")
                },
                "required": ["command"]
            }),
        },
    ]
}

/// Human-readable description of a call that needs confirmation, or `None`
/// for harmless operations.
pub fn approval_reason(name: &str, args: &Value) -> Option<String> {
    let s = |key: &str| args[key].as_str().unwrap_or("").trim().to_string();
    match name {
        "run_command" => Some(format!("Запустить команду: {}", s("command"))),
        "delete_path" => Some(format!("Удалить: {}", s("path"))),
        _ => None,
    }
}

/// Execute one tool call. Errors are returned as readable Russian text.
pub fn run(root: &Path, name: &str, args: &Value) -> Result<String, String> {
    match name {
        "list_dir" => list_dir(root, args),
        "read_file" => read_file(root, args),
        "write_file" => write_file(root, args),
        "edit_file" => edit_file(root, args),
        "create_dir" => create_dir(root, args),
        "delete_path" => delete_path(root, args),
        "search_files" => search_files(root, args),
        "find_files" => find_files(root, args),
        "run_command" => run_command(root, args),
        other => Err(format!("Неизвестный инструмент: {other}")),
    }
}

fn arg_path(args: &Value, key: &str, default: &str) -> String {
    args[key]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default)
        .to_string()
}

/// Lexically normalise a path and make sure it stays inside `root`.
fn resolve(root: &Path, raw: &str) -> Result<PathBuf, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("Пустой путь".to_string());
    }
    let candidate = Path::new(raw);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        root.join(candidate)
    };
    let mut out = PathBuf::new();
    for comp in joined.components() {
        match comp {
            Component::Prefix(_) | Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
        }
    }
    if !within(root, &out) {
        return Err(format!(
            "Путь «{raw}» выходит за пределы рабочей папки {}",
            root.display()
        ));
    }
    Ok(out)
}

fn within(root: &Path, path: &Path) -> bool {
    let mut r = root.to_string_lossy().to_lowercase();
    let p = path.to_string_lossy().to_lowercase();
    if !r.ends_with('\\') && !r.ends_with('/') {
        r.push('\\');
    }
    p == r.trim_end_matches('\\') || p.starts_with(&r)
}

fn rel(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push_str("\n… (обрезано)");
    out
}

fn list_dir(root: &Path, args: &Value) -> Result<String, String> {
    let path = resolve(root, &arg_path(args, "path", "."))?;
    let mut entries: Vec<(String, bool, u64)> = Vec::new();
    for entry in fs::read_dir(&path)
        .map_err(|e| format!("Не удалось прочитать {}: {e}", path.display()))?
        .flatten()
    {
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        let name = entry.file_name().to_string_lossy().to_string();
        entries.push((name, meta.is_dir(), meta.len()));
    }
    entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));
    if entries.is_empty() {
        return Ok(format!("{} пустая", rel(root, &path)));
    }
    let mut out = format!("{}\n", rel(root, &path));
    for (name, dir, size) in entries.iter().take(400) {
        if *dir {
            out.push_str(&format!("  {name}/\n"));
        } else {
            out.push_str(&format!("  {name}  ({size} б)\n"));
        }
    }
    if entries.len() > 400 {
        out.push_str("… (список обрезан)\n");
    }
    Ok(out)
}

fn read_file(root: &Path, args: &Value) -> Result<String, String> {
    let path = resolve(root, &arg_path(args, "path", ""))?;
    let meta = fs::metadata(&path).map_err(|e| format!("Нет файла {}: {e}", path.display()))?;
    if meta.is_dir() {
        return Err(format!("{} — это папка", rel(root, &path)));
    }
    if meta.len() > 4 * 1024 * 1024 {
        return Err("Файл больше 4 МБ, читать целиком нельзя".to_string());
    }
    let text = fs::read_to_string(&path)
        .map_err(|e| format!("Не текстовый файл или нет доступа: {e}"))?;
    let start = args["start_line"].as_u64().unwrap_or(1).max(1) as usize;
    let end = args["end_line"]
        .as_u64()
        .map(|v| v as usize)
        .unwrap_or(start.saturating_add(399));
    let end = end.max(start);
    let total = text.lines().count();
    let mut out = String::new();
    for (i, line) in text.lines().enumerate() {
        let n = i + 1;
        if n < start {
            continue;
        }
        if n > end || out.len() > 60 * 1024 {
            break;
        }
        out.push_str(&format!("{n:>5}\t{line}\n"));
    }
    if out.is_empty() {
        return Ok(format!(
            "{}: строки {start}..{end} пусты (всего {total})",
            rel(root, &path)
        ));
    }
    out.push_str(&format!("\n[{start}..{} из {total}]", (end).min(total)));
    Ok(out)
}

fn write_file(root: &Path, args: &Value) -> Result<String, String> {
    let path = resolve(root, &arg_path(args, "path", ""))?;
    let content = args["content"].as_str().unwrap_or("");
    if content.len() > 2 * 1024 * 1024 {
        return Err("Слишком большой файл (лимит 2 МБ)".to_string());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Не удалось создать папку: {e}"))?;
    }
    fs::write(&path, content).map_err(|e| format!("Не удалось записать: {e}"))?;
    Ok(format!(
        "Записано {} б в {}",
        content.len(),
        rel(root, &path)
    ))
}

fn edit_file(root: &Path, args: &Value) -> Result<String, String> {
    let path = resolve(root, &arg_path(args, "path", ""))?;
    let old = args["old_string"].as_str().unwrap_or("");
    let new = args["new_string"].as_str().unwrap_or("");
    let all = args["replace_all"].as_bool().unwrap_or(false);
    if old.is_empty() {
        return Err("old_string пустой".to_string());
    }
    let text = fs::read_to_string(&path).map_err(|e| format!("Нет файла: {e}"))?;
    let count = text.matches(old).count();
    if count == 0 {
        return Err(format!(
            "old_string не найден в {} (проверьте отступы)",
            rel(root, &path)
        ));
    }
    if count > 1 && !all {
        return Err(format!(
            "old_string встречается {count} раз — добавьте контекст или replace_all=true"
        ));
    }
    let updated = if all {
        text.replace(old, new)
    } else {
        text.replacen(old, new, 1)
    };
    fs::write(&path, &updated).map_err(|e| format!("Не удалось записать: {e}"))?;
    Ok(format!(
        "Обновлено {} (совпадений: {})",
        rel(root, &path),
        if all { count } else { 1 }
    ))
}

fn create_dir(root: &Path, args: &Value) -> Result<String, String> {
    let path = resolve(root, &arg_path(args, "path", ""))?;
    fs::create_dir_all(&path).map_err(|e| format!("Не удалось создать папку: {e}"))?;
    Ok(format!("Создана папка {}", rel(root, &path)))
}

fn delete_path(root: &Path, args: &Value) -> Result<String, String> {
    let path = resolve(root, &arg_path(args, "path", ""))?;
    if path == *root {
        return Err("Нельзя удалить саму рабочую папку".to_string());
    }
    let meta = fs::metadata(&path).map_err(|e| format!("Нет такого пути: {e}"))?;
    if meta.is_dir() {
        fs::remove_dir(&path).map_err(|e| {
            format!("Папка не пустая или занята (удалите файлы по одному): {e}")
        })?;
    } else {
        fs::remove_file(&path).map_err(|e| format!("Не удалось удалить: {e}"))?;
    }
    Ok(format!("Удалено {}", rel(root, &path)))
}

fn skip_dir(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | ".svn"
            | ".hg"
            | "node_modules"
            | "target"
            | "bin"
            | "obj"
            | "dist"
            | "build"
            | ".next"
            | "vendor"
            | "__pycache__"
            | ".vs"
            | ".idea"
    )
}

fn walk(dir: &Path, depth: usize, files: &mut Vec<PathBuf>, limit: usize) {
    if depth > 12 || files.len() >= limit {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if files.len() >= limit {
            return;
        }
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        if meta.is_dir() {
            if !skip_dir(&name) {
                walk(&path, depth + 1, files, limit);
            }
        } else {
            files.push(path);
        }
    }
}

fn search_files(root: &Path, args: &Value) -> Result<String, String> {
    let dir = resolve(root, &arg_path(args, "path", "."))?;
    let needle = args["pattern"].as_str().unwrap_or("").trim().to_lowercase();
    if needle.is_empty() {
        return Err("pattern пустой".to_string());
    }
    let glob = args["glob"].as_str().unwrap_or("").trim();
    let mut files = Vec::new();
    walk(&dir, 0, &mut files, 20_000);
    let mut out = String::new();
    let mut hits = 0usize;
    for path in files {
        if hits >= 200 {
            break;
        }
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if !glob.is_empty() && !wildcard(glob, &name) {
            continue;
        }
        let meta = match fs::metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if meta.len() > 1024 * 1024 {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        for (i, line) in text.lines().enumerate() {
            if line.to_lowercase().contains(&needle) {
                out.push_str(&format!(
                    "{}:{}: {}\n",
                    rel(root, &path),
                    i + 1,
                    clip(line.trim(), 220)
                ));
                hits += 1;
                if hits >= 200 {
                    break;
                }
            }
        }
    }
    if out.is_empty() {
        Ok(format!("Ничего не найдено по «{}»", args["pattern"].as_str().unwrap_or("")))
    } else {
        Ok(out)
    }
}

fn find_files(root: &Path, args: &Value) -> Result<String, String> {
    let dir = resolve(root, &arg_path(args, "path", "."))?;
    let pattern = args["pattern"].as_str().unwrap_or("").trim().to_string();
    if pattern.is_empty() {
        return Err("pattern пустой".to_string());
    }
    let mut files = Vec::new();
    walk(&dir, 0, &mut files, 50_000);
    let mut out = String::new();
    let mut hits = 0usize;
    for path in files {
        if hits >= 200 {
            break;
        }
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let rel_path = rel(root, &path);
        if wildcard(&pattern, &name) || wildcard(&pattern, &rel_path) {
            out.push_str(&rel_path);
            out.push('\n');
            hits += 1;
        }
    }
    if out.is_empty() {
        Ok(format!("Файлы по «{pattern}» не найдены"))
    } else {
        Ok(out)
    }
}

fn wildcard(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut resume = 0usize;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            resume = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            resume += 1;
            ti = resume;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn run_command(root: &Path, args: &Value) -> Result<String, String> {
    let command = args["command"].as_str().unwrap_or("").trim().to_string();
    if command.is_empty() {
        return Err("command пустой".to_string());
    }
    let cwd = resolve(root, &arg_path(args, "cwd", "."))?;
    let timeout = args["timeout_secs"]
        .as_u64()
        .unwrap_or(60)
        .clamp(1, 120);

    let mut cmd = Command::new("cmd");
    cmd.arg("/C")
        .arg(&command)
        .current_dir(&cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| format!("Не удалось запустить: {e}"))?;

    fn drain<R: Read + Send + 'static>(mut r: R) -> std::sync::mpsc::Receiver<String> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut stored = Vec::new();
            let mut buf = [0u8; 8192];
            loop {
                match r.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if stored.len() < 64 * 1024 {
                            let room = 64 * 1024 - stored.len();
                            stored.extend_from_slice(&buf[..n.min(room)]);
                        }
                    }
                    Err(_) => break,
                }
            }
            let _ = tx.send(String::from_utf8_lossy(&stored).into_owned());
        });
        rx
    }

    let out_rx = child.stdout.take().map(drain);
    let err_rx = child.stderr.take().map(drain);

    let started = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if started.elapsed() > Duration::from_secs(timeout) {
                    let _ = child.kill();
                    timed_out = true;
                    break None;
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            Err(e) => return Err(format!("Ожидание команды: {e}")),
        }
    };

    // Never block the agent forever on a grandchild that inherited the pipes.
    let wait = Duration::from_millis(1500);
    let stdout = out_rx
        .map(|rx| rx.recv_timeout(wait).unwrap_or_default())
        .unwrap_or_default();
    let stderr = err_rx
        .map(|rx| rx.recv_timeout(wait).unwrap_or_default())
        .unwrap_or_default();
    let mut out = String::new();
    out.push_str(&format!("$ {command}\n"));
    if !stdout.trim().is_empty() {
        out.push_str(&stdout);
        if !out.ends_with('\n') {
            out.push('\n');
        }
    }
    if !stderr.trim().is_empty() {
        out.push_str("[stderr]\n");
        out.push_str(&stderr);
    }
    if timed_out {
        out.push_str(&format!("\n[таймаут {timeout} с, процесс остановлен]"));
    } else if let Some(status) = status {
        out.push_str(&format!("\n[код {}]", status.code().unwrap_or(-1)));
    }
    Ok(clip(&out, 12_000))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "island_tools_{tag}_{}_{}",
            std::process::id(),
            nanos
        ));
        let _ = fs::create_dir_all(&dir);
        fs::canonicalize(&dir).unwrap()
    }

    #[test]
    fn rejects_paths_outside_workspace() {
        let root = temp_root("sandbox");
        assert!(resolve(&root, "../secret.txt").is_err());
        assert!(resolve(&root, "sub/../../secret.txt").is_err());
        assert!(resolve(&root, "sub/file.txt").is_ok());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn writes_edits_and_reads_a_file() {
        let root = temp_root("edit");
        let p = json!({"path": "src/app.rs", "content": "fn main() {\n  old();\n}\n"});
        run(&root, "write_file", &p).unwrap();
        let e = json!({"path": "src/app.rs", "old_string": "old();", "new_string": "new();"});
        run(&root, "edit_file", &e).unwrap();
        let r = json!({"path": "src/app.rs"});
        let text = run(&root, "read_file", &r).unwrap();
        assert!(text.contains("new();"));
        assert!(!text.contains("old();"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn wildcard_matches_paths() {
        assert!(wildcard("*.rs", "app.rs"));
        assert!(wildcard("src/**/mod.rs", "src/ui/mod.rs"));
        assert!(!wildcard("*.rs", "app.txt"));
    }
}
