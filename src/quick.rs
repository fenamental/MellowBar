//! Quick-launch command palette (Alt+Space by default).
//!
//! A small Spotlight / Everything-style search window: applications from the
//! Start Menu and App Paths registry, files from a background index of local
//! drives, and a few MellowBar commands. It has its own layered HWND and D2D
//! renderer, and is driven from the main loop via `tick`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::w;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::HBRUSH;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ActivateKeyboardLayout, GetAsyncKeyState, GetKeyboardLayout, GetKeyState, SetFocus,
    ACTIVATE_KEYBOARD_LAYOUT_FLAGS, HKL, VK_CONTROL, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::app::{App, SettingsSection};
use crate::render::{Align, Color, Renderer};
use crate::system;

pub const W: f32 = 760.0;
pub const H: f32 = 520.0;
const ZOOM: f32 = 1.15;
const MARGIN: f32 = 14.0;
const CARD_W: f32 = W - MARGIN * 2.0;
/// Compact search-bar height (the palette opens as just this bar).
const BAR_H: f32 = 58.0;
/// Room kept under the card for the drop shadow.
const BOTTOM_PAD: f32 = 24.0;
const ROW_H: f32 = 50.0;
const VISIBLE_ROWS: usize = 7;
const MAX_FILES: usize = 200_000;

// ---------------------------------------------------------------------------
// Hotkey parsing / formatting
// ---------------------------------------------------------------------------

pub fn vk_name(vk: u16) -> Option<String> {
    let s = match vk {
        0x20 => "Space".to_string(),
        0x09 => "Tab".to_string(),
        0x0D => "Enter".to_string(),
        0x08 => "Backspace".to_string(),
        0x2E => "Delete".to_string(),
        0x2D => "Insert".to_string(),
        0x24 => "Home".to_string(),
        0x23 => "End".to_string(),
        0x21 => "PageUp".to_string(),
        0x22 => "PageDown".to_string(),
        0x25 => "Left".to_string(),
        0x26 => "Up".to_string(),
        0x27 => "Right".to_string(),
        0x28 => "Down".to_string(),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        0x41..=0x5A => ((vk as u8) as char).to_string(),
        0x30..=0x39 => ((vk as u8) as char).to_string(),
        _ => return None,
    };
    Some(s)
}

fn name_to_vk(name: &str) -> Option<u32> {
    let u = name.to_ascii_uppercase();
    let vk = match u.as_str() {
        "SPACE" => 0x20,
        "TAB" => 0x09,
        "ENTER" | "RETURN" => 0x0D,
        "BACKSPACE" => 0x08,
        "DELETE" | "DEL" => 0x2E,
        "INSERT" | "INS" => 0x2D,
        "HOME" => 0x24,
        "END" => 0x23,
        "PAGEUP" | "PGUP" => 0x21,
        "PAGEDOWN" | "PGDN" => 0x22,
        "LEFT" => 0x25,
        "UP" => 0x26,
        "RIGHT" => 0x27,
        "DOWN" => 0x28,
        s if s.len() == 1 && s.as_bytes()[0].is_ascii_alphanumeric() => s.as_bytes()[0] as u32,
        s if s.starts_with('F') => {
            let n: u32 = s[1..].parse().ok()?;
            if (1..=24).contains(&n) {
                0x6F + n
            } else {
                return None;
            }
        }
        _ => return None,
    };
    Some(vk)
}

/// Parse `"Alt+Space"` into `(modifiers, virtual-key)`. Modifier bits match
/// Win32 `MOD_ALT/CONTROL/SHIFT/WIN`.
pub fn parse_hotkey(s: &str) -> Option<(u32, u32)> {
    let mut mods = 0u32;
    let mut vk = None;
    for part in s.split('+') {
        let p = part.trim();
        if p.is_empty() {
            return None;
        }
        match p.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods |= 0x0002,
            "alt" => mods |= 0x0001,
            "shift" => mods |= 0x0004,
            "win" | "windows" | "super" => mods |= 0x0008,
            _ => {
                if vk.is_some() {
                    return None;
                }
                vk = name_to_vk(p);
                vk?;
            }
        }
    }
    Some((mods, vk?))
}

/// Build a hotkey string from a key press. Requiring a modifier (except for
/// F-keys) keeps the global hotkey from stealing ordinary typing.
pub fn hotkey_from_key(
    vk: u16,
    ctrl: bool,
    alt: bool,
    shift: bool,
    win: bool,
) -> Option<String> {
    let key = vk_name(vk)?;
    let mut parts: Vec<&str> = Vec::new();
    if ctrl {
        parts.push("Ctrl");
    }
    if alt {
        parts.push("Alt");
    }
    if shift {
        parts.push("Shift");
    }
    if win {
        parts.push("Win");
    }
    if parts.is_empty() && !(0x70..=0x87).contains(&vk) {
        return None;
    }
    let mut out = parts.join("+");
    if !out.is_empty() {
        out.push('+');
    }
    out.push_str(&key);
    Some(out)
}

pub fn pretty_hotkey(s: &str) -> String {
    parse_hotkey(s)
        .map(|_| s.split('+').map(|p| p.trim()).collect::<Vec<_>>().join(" + "))
        .unwrap_or_else(|| s.to_string())
}

// ---------------------------------------------------------------------------
// Index: applications + files
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct AppEntry {
    name: String,
    name_lower: String,
    path: String,
}

#[derive(Clone)]
struct FileEntry {
    name_lower: String,
    path: String,
}

#[derive(Default)]
struct FileIndex {
    files: Vec<FileEntry>,
    done: bool,
}

#[derive(Clone)]
enum Action {
    Open(String),
    Command(Command),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Command {
    Settings,
    ToggleBlur,
    Downloads,
    Github,
}

impl Command {
    const ALL: [Command; 4] = [
        Command::Settings,
        Command::ToggleBlur,
        Command::Downloads,
        Command::Github,
    ];
    fn title(self, app: &App) -> &'static str {
        match self {
            Command::Settings => "Настройки MellowBar",
            Command::ToggleBlur => {
                if app.settings.island_blur {
                    "Выключить размытие острова"
                } else {
                    "Включить размытие острова"
                }
            }
            Command::Downloads => "Открыть Загрузки",
            Command::Github => "MellowBar на GitHub",
        }
    }
    fn desc(self) -> &'static str {
        match self {
            Command::Settings => "Открыть окно настроек",
            Command::ToggleBlur => "Экспериментальная прозрачность и стекло",
            Command::Downloads => "Папка загрузок пользователя",
            Command::Github => "Репозиторий проекта в браузере",
        }
    }
    fn command_icon(cmd: Command) -> Option<String> {
        match cmd {
            Command::Downloads => std::env::var("USERPROFILE")
                .ok()
                .map(|p| format!("{p}\\Downloads")),
            _ => std::env::current_exe()
                .ok()
                .map(|p| p.to_string_lossy().to_string()),
        }
    }
    fn keys(self) -> &'static str {
        match self {
            Command::Settings => "settings настройки параметры",
            Command::ToggleBlur => "blur transparency размытие прозрачность стекло",
            Command::Downloads => "downloads загрузки файлы",
            Command::Github => "github git репозиторий сайт",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    App,
    File,
    Command,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Kind::App => "Приложение",
            Kind::File => "Программа",
            Kind::Command => "Команда",
        }
    }
}

#[derive(Clone)]
struct Row {
    title: String,
    sub: String,
    kind: Kind,
    /// File system path whose real shell icon should be shown.
    icon: Option<String>,
    action: Action,
}

fn display_program_name(name: &str) -> String {
    let low = name.to_ascii_lowercase();
    if (low.ends_with(".exe") || low.ends_with(".lnk")) && name.len() > 4 {
        name[..name.len() - 4].to_string()
    } else {
        name.to_string()
    }
}

/// Shortcut targets are shown without the `.lnk` suffix in subtitles too.
fn clean_shortcut_path(path: &str) -> String {
    let low = path.to_ascii_lowercase();
    if low.ends_with(".lnk") && path.len() > 4 {
        path[..path.len() - 4].to_string()
    } else {
        path.to_string()
    }
}

fn skip_app_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    [
        "uninstall",
        "удалить",
        "удаление",
        "readme",
        "прочти",
        "help",
        "справка",
        "website",
        "сайт",
        "documentation",
        "release notes",
        "лицензи",
        "license",
        "mellowbar",
    ]
    .iter()
    .any(|w| n.contains(w))
}

fn scan_apps() -> Vec<AppEntry> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<AppEntry> = Vec::new();
    let mut add = |name: String, path: String, out: &mut Vec<AppEntry>, seen: &mut HashSet<String>| {
        let name = name.trim().to_string();
        if name.is_empty() || skip_app_name(&name) {
            return;
        }
        let low = name.to_lowercase();
        if seen.insert(low.clone()) {
            out.push(AppEntry {
                name,
                name_lower: low,
                path,
            });
        }
    };

    // Start Menu shortcuts (per user and all users).
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(appdata) = std::env::var("APPDATA") {
        roots.push(
            PathBuf::from(appdata)
                .join("Microsoft\\Windows\\Start Menu\\Programs"),
        );
    }
    if let Ok(programdata) = std::env::var("ProgramData") {
        roots.push(
            PathBuf::from(programdata)
                .join("Microsoft\\Windows\\Start Menu\\Programs"),
        );
    }
    fn walk_lnk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        if depth > 5 || out.len() > 600 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for ent in rd.flatten() {
            let p = ent.path();
            let Ok(ft) = ent.file_type() else { continue };
            if ft.is_dir() {
                walk_lnk(&p, depth + 1, out);
            } else if p.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("lnk")).unwrap_or(false) {
                out.push(p);
            }
        }
    }
    let mut lnks = Vec::new();
    for r in roots {
        walk_lnk(&r, 0, &mut lnks);
    }
    for p in lnks {
        if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
            add(stem.to_string(), p.to_string_lossy().to_string(), &mut out, &mut seen);
        }
    }

    // App Paths registry: catches apps without a Start Menu shortcut.
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    use winreg::RegKey;
    for root in [RegKey::predef(HKEY_LOCAL_MACHINE), RegKey::predef(HKEY_CURRENT_USER)] {
        let Ok(key) = root.open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\App Paths") else {
            continue;
        };
        for sub in key.enum_keys().flatten() {
            let Ok(path) = key.open_subkey(&sub).and_then(|k| k.get_value::<String, _>("")) else {
                continue;
            };
            let exe = sub.trim_end_matches(".exe");
            if exe.is_empty() {
                continue;
            }
            let mut chars = exe.chars();
            let name: String = match chars.next() {
                Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
                None => continue,
            };
            add(name, path.trim_matches('"').to_string(), &mut out, &mut seen);
        }
    }
    // Built-in Windows tools: they live in system folders that the file index
    // skips, so add them explicitly.
    let sysroot = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());
    let mut system: Vec<(String, String)> = vec![
        ("Командная строка".into(), format!("{sysroot}\\System32\\cmd.exe")),
        ("PowerShell".into(), format!("{sysroot}\\System32\\WindowsPowerShell\\v1.0\\powershell.exe")),
        ("Проводник".into(), format!("{sysroot}\\explorer.exe")),
        ("Панель управления".into(), format!("{sysroot}\\System32\\control.exe")),
        ("Редактор реестра".into(), format!("{sysroot}\\regedit.exe")),
        ("Диспетчер задач".into(), format!("{sysroot}\\System32\\taskmgr.exe")),
        ("Блокнот".into(), format!("{sysroot}\\System32\\notepad.exe")),
        ("Калькулятор".into(), format!("{sysroot}\\System32\\calc.exe")),
        ("Paint".into(), format!("{sysroot}\\System32\\mspaint.exe")),
        ("Монитор ресурсов".into(), format!("{sysroot}\\System32\\resmon.exe")),
        ("Службы".into(), format!("{sysroot}\\System32\\services.msc")),
        ("Диспетчер устройств".into(), format!("{sysroot}\\System32\\devmgmt.msc")),
        ("Управление компьютером".into(), format!("{sysroot}\\System32\\compmgmt.msc")),
        ("Просмотр событий".into(), format!("{sysroot}\\System32\\eventvwr.msc")),
        ("Параметры".into(), "ms-settings:".into()),
    ];
    let pwsh = format!(
        "{}\\PowerShell\\7\\pwsh.exe",
        std::env::var("ProgramFiles").unwrap_or_else(|_| "C:\\Program Files".to_string())
    );
    if Path::new(&pwsh).exists() {
        system.push(("PowerShell 7".into(), pwsh));
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let wt = format!("{profile}\\AppData\\Local\\Microsoft\\WindowsApps\\wt.exe");
        if Path::new(&wt).exists() {
            system.push(("Терминал".into(), wt));
        }
    }
    for (name, path) in system {
        if path.starts_with("ms-settings:") || Path::new(&path).exists() {
            add(name, path, &mut out, &mut seen);
        }
    }
    out.sort_by(|a, b| a.name_lower.cmp(&b.name_lower));
    out
}

const SKIP_DIRS: &[&str] = &[
    "windows",
    "winsxs",
    "programdata",
    "appdata",
    "$recycle.bin",
    "system volume information",
    "node_modules",
    ".git",
    "target",
    "temp",
    "tmp",
    "cache",
    "caches",
    "onedrivetemp",
    "recovery",
    "perflogs",
    "msocache",
    "intel",
    "amd",
    "nvidia",
    "drivers",
    ".cargo",
    ".rustup",
    "site-packages",
    "venv",
    ".venv",
    ".vscode",
    "microsoft",
    "packages",
];

fn walk_files(dir: &Path, depth: usize, out: &mut Vec<FileEntry>, count: &AtomicUsize, done: &AtomicBool) {
    if depth > 16 || count.load(Ordering::Relaxed) >= MAX_FILES || done.load(Ordering::Relaxed) {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut subdirs: Vec<PathBuf> = Vec::new();
    for ent in rd.flatten() {
        if count.load(Ordering::Relaxed) >= MAX_FILES {
            break;
        }
        let Ok(ft) = ent.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        let path = ent.path();
        let name = ent.file_name().to_string_lossy().to_string();
        if ft.is_dir() {
            let low = name.to_ascii_lowercase();
            if SKIP_DIRS.contains(&low.as_str()) || name.starts_with('.') {
                continue;
            }
            subdirs.push(path);
        } else if ft.is_file() {
            // Only executable programs; shortcuts are covered by the Start
            // Menu app list (and shown as apps, never as .lnk files).
            let low = name.to_ascii_lowercase();
            if !low.ends_with(".exe") {
                continue;
            }
            if name.starts_with('~')
                || name.starts_with('$')
                || name.starts_with('.')
                || low.starts_with("unins")
                || low.contains("setup")
                || low.contains("vcredist")
                || low.contains("crash")
                || low.contains("updater")
            {
                continue;
            }
            if name.len() > 160 {
                continue;
            }
            let name_lower = name.to_lowercase();
            out.push(FileEntry {
                name_lower,
                path: path.to_string_lossy().to_string(),
            });
            count.fetch_add(1, Ordering::Relaxed);
        }
    }
    for d in subdirs {
        walk_files(&d, depth + 1, out, count, done);
    }
}

fn start_file_index(index: Arc<Mutex<FileIndex>>, count: Arc<AtomicUsize>, stop: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let mut roots: Vec<PathBuf> = Vec::new();
        for letter in b'C'..=b'Z' {
            let root = format!("{}:\\", letter as char);
            let p = PathBuf::from(&root);
            if p.exists() {
                roots.push(p);
            }
        }
        let mut entries: Vec<FileEntry> = Vec::new();
        for root in roots {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            walk_files(&root, 0, &mut entries, &count, &stop);
        }
        entries.sort_by(|a, b| a.name_lower.cmp(&b.name_lower));
        if let Ok(mut guard) = index.lock() {
            guard.files = entries;
            guard.done = true;
        }
    });
}

// ---------------------------------------------------------------------------
// Palette state and drawing
// ---------------------------------------------------------------------------

struct Quick {
    hwnd: HWND,
    renderer: Option<Renderer>,
    scale: f32,
    open: bool,
    closing: bool,
    open_t: f32,
    dirty: bool,
    dt: f32,
    last: Instant,
    opened_at: Instant,
    next_blink: Instant,
    next_index_poll: Instant,
    query: String,
    rows: Vec<Row>,
    sel: usize,
    scroll: usize,
    hover: Option<usize>,
    row_hits: Vec<(usize, f32, f32, f32, f32)>,
    apps: Vec<AppEntry>,
    files: Arc<Mutex<FileIndex>>,
    file_count: Arc<AtomicUsize>,
    index_started: bool,
    icons: (HICON, HICON),
    /// How many rows currently fit (updated while the palette expands).
    vis_rows: usize,
    /// Current window height in logical pixels (compact bar .. full list).
    cur_h: f32,
    /// Expansion progress: 0 = compact search bar, 1 = full results list.
    expand_t: f32,
    /// Alt+Shift / Ctrl+Shift language switch: remember the layout before the
    /// combo and check shortly after key release whether the system switched
    /// it; if not, switch it ourselves.
    lang_pending: bool,
    lang_before: usize,
    lang_at: Instant,
    /// Previous state of the left mouse button for outside-click dismissal.
    lbtn_down: bool,
    /// Whether showing the palette actually took the foreground (then losing
    /// it to another window means the user clicked elsewhere).
    has_fg: bool,
}

static mut QUIK: *mut Quick = null_mut();
static mut Q_APP: *mut App = null_mut();
static mut Q_ICONS: (HICON, HICON) = (HICON(null_mut()), HICON(null_mut()));

fn win_class() -> HINSTANCE {
    unsafe {
        let hmodule = GetModuleHandleW(None).unwrap_or_default();
        let hinstance = HINSTANCE(hmodule.0);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(quick_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: Q_ICONS.0,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH(null_mut()),
            lpszMenuName: windows::core::PCWSTR::null(),
            lpszClassName: w!("MellowBarQuick"),
            hIconSm: Q_ICONS.1,
        };
        let _ = RegisterClassExW(&wc);
        hinstance
    }
}

pub fn set_icons(big: HICON, small: HICON) {
    unsafe {
        Q_ICONS = (big, small);
    }
}

impl Quick {
    fn blank() -> Self {
        Self {
            hwnd: HWND(null_mut()),
            renderer: None,
            scale: 1.0,
            open: false,
            closing: false,
            open_t: 0.0,
            dirty: true,
            dt: 0.0,
            last: Instant::now(),
            opened_at: Instant::now(),
            next_blink: Instant::now(),
            next_index_poll: Instant::now(),
            query: String::new(),
            rows: Vec::new(),
            sel: 0,
            scroll: 0,
            hover: None,
            row_hits: Vec::new(),
            apps: Vec::new(),
            files: Arc::new(Mutex::new(FileIndex::default())),
            file_count: Arc::new(AtomicUsize::new(0)),
            index_started: false,
            icons: (HICON(null_mut()), HICON(null_mut())),
            vis_rows: VISIBLE_ROWS,
            cur_h: MARGIN + BAR_H + BOTTOM_PAD,
            expand_t: 0.0,
            lang_pending: false,
            lang_before: 0,
            lang_at: Instant::now(),
            lbtn_down: false,
            has_fg: false,
        }
    }

    fn ensure_renderer(&mut self, scale: f32) {
        if self.renderer.is_none() || (self.scale - scale).abs() > 0.001 {
            if let Ok(r) = Renderer::new(W, H, scale) {
                self.renderer = Some(r);
                self.scale = scale;
            }
        }
    }

    fn close(&mut self) {
        if self.open && !self.closing {
            self.closing = true;
            self.dirty = true;
        }
    }

    fn visible_rows(&self) -> usize {
        self.vis_rows.max(1)
    }

    fn clamp_selection(&mut self) {
        if self.rows.is_empty() {
            self.sel = 0;
            self.scroll = 0;
            return;
        }
        if self.sel >= self.rows.len() {
            self.sel = self.rows.len() - 1;
        }
        let vis = self.visible_rows();
        if self.sel < self.scroll {
            self.scroll = self.sel;
        } else if self.sel >= self.scroll + vis {
            self.scroll = self.sel + 1 - vis;
        }
        let max_scroll = self.rows.len().saturating_sub(vis);
        if self.scroll > max_scroll {
            self.scroll = max_scroll;
        }
    }

    fn rebuild_rows(&mut self, app: &App) {
        let q = self.query.trim().to_lowercase();
        let mut rows: Vec<Row> = Vec::new();
        if q.is_empty() {
            // Compact bar only: no suggestions until the user types.
        } else {
            let tokens: Vec<&str> = q.split_whitespace().collect();
            let score = |hay: &str| -> Option<i32> {
                if let Some(pos) = hay.find(&q) {
                    let boundary = pos == 0
                        || hay[..pos]
                            .chars()
                            .last()
                            .map(|c| matches!(c, ' ' | '-' | '_' | '.' | '\\' | '/' | '(' | '['))
                            .unwrap_or(false);
                    let base = if hay == q {
                        120
                    } else if pos == 0 {
                        100
                    } else if boundary {
                        85
                    } else {
                        55 - pos.min(35) as i32
                    };
                    return Some(base);
                }
                if tokens.len() > 1 && tokens.iter().all(|t| hay.contains(t)) {
                    return Some(40);
                }
                None
            };
            let mut scored: Vec<(i32, Row)> = Vec::new();
            for cmd in Command::ALL {
                let title = cmd.title(app).to_lowercase();
                if let Some(s) = score(&title)
                    .or_else(|| score(cmd.keys()))
                    .or_else(|| score(&cmd.desc().to_lowercase()))
                {
                    scored.push((
                        s + 30,
                        Row {
                            title: cmd.title(app).to_string(),
                            sub: cmd.desc().to_string(),
                            kind: Kind::Command,
                            icon: Command::command_icon(cmd),
                            action: Action::Command(cmd),
                        },
                    ));
                }
            }
            for a in &self.apps {
                if let Some(s) = score(&a.name_lower).or_else(|| score(&a.path.to_lowercase())) {
                    scored.push((
                        s + 25,
                        Row {
                            title: a.name.clone(),
                            sub: clean_shortcut_path(&a.path),
                            kind: Kind::App,
                            icon: Some(a.path.clone()),
                            action: Action::Open(a.path.clone()),
                        },
                    ));
                }
            }
            let app_paths: HashSet<String> =
                self.apps.iter().map(|a| a.path.to_lowercase()).collect();
            let mut file_hits: Vec<(i32, String, String)> = Vec::new();
            if q.chars().count() >= 2 {
                if let Ok(guard) = self.files.try_lock() {
                    let mut weak: Vec<(i32, String, String)> = Vec::new();
                    for f in &guard.files {
                        if let Some(s) = score(&f.name_lower) {
                            if app_paths.contains(&f.path.to_lowercase()) {
                                continue;
                            }
                            let raw = f
                                .path
                                .rsplit(['\\', '/'])
                                .next()
                                .unwrap_or(&f.path);
                            let name = display_program_name(raw);
                            if s >= 85 {
                                if file_hits.len() < 90 {
                                    file_hits.push((s, name, f.path.clone()));
                                }
                            } else if weak.len() < 60 {
                                weak.push((s, name, f.path.clone()));
                            }
                        }
                    }
                    file_hits.extend(weak);
                }
            }
            file_hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.len().cmp(&b.1.len())));
            file_hits.truncate(25);
            for (s, name, path) in file_hits {
                scored.push((
                    s - 15,
                    Row {
                        title: name,
                        sub: path.clone(),
                        kind: Kind::File,
                        icon: Some(path.clone()),
                        action: Action::Open(path),
                    },
                ));
            }
            scored.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| a.1.title.to_lowercase().len().cmp(&b.1.title.to_lowercase().len()))
            });
            rows = scored.into_iter().map(|(_, r)| r).take(60).collect();
        }
        self.rows = rows;
        self.clamp_selection();
    }

    fn run_action(&mut self, app: &mut App, action: Action, reveal: bool) {
        match action {
            Action::Open(path) => {
                if reveal {
                    system::reveal_path(&path);
                } else {
                    system::open_path(&path);
                }
            }
            Action::Command(cmd) => match cmd {
                Command::Settings => app.request_settings(SettingsSection::General),
                Command::ToggleBlur => {
                    app.settings.island_blur = !app.settings.island_blur;
                    app.save();
                    app.dirty = true;
                }
                Command::Downloads => {
                    if let Ok(profile) = std::env::var("USERPROFILE") {
                        let p = PathBuf::from(profile).join("Downloads");
                        system::open_path(&p.to_string_lossy());
                    }
                }
                Command::Github => {
                    app.pending_open =
                        Some("https://github.com/fenamental/MellowBar".to_string());
                }
            },
        }
        app.dirty = true;
    }

    fn launch(&mut self, app: &mut App, index: usize, reveal: bool) {
        if let Some(row) = self.rows.get(index).cloned() {
            self.close();
            self.run_action(app, row.action, reveal);
            app.dirty = true;
        }
    }

    fn render(&mut self, app: &mut App) {
        let Some(mut r) = self.renderer.take() else {
            return;
        };
        let ease = 1.0 - (1.0 - self.open_t.clamp(0.0, 1.0)).powi(3);
        let ex = 1.0 - (1.0 - self.expand_t.clamp(0.0, 1.0)).powi(3);
        let full_card = H - MARGIN - BOTTOM_PAD;
        let card_h = BAR_H + (full_card - BAR_H) * ex;
        let cur_h = MARGIN + card_h + BOTTOM_PAD;
        self.cur_h = cur_h;
        let k = 1.0 - 0.03 * (1.0 - ease);
        r.begin();
        if k < 0.9999 {
            r.push_transform(W * 0.5 * (1.0 - k), cur_h * 0.5 * (1.0 - k), k);
        }
        self.draw(&mut r, app);
        if k < 0.9999 {
            r.pop_transform();
        }
        r.end();
        if !self.hwnd.0.is_null() {
            r.present_faded_size(self.hwnd, W, cur_h, ease);
        }
        self.renderer = Some(r);
        self.dirty = false;
    }

    fn draw(&mut self, r: &mut Renderer, app: &App) {
        let text = Color::rgb(0xF2F2F4);
        let muted = Color::rgba(0xFFFFFF, 0.58);
        let dim = Color::rgba(0xFFFFFF, 0.36);
        let line = Color::rgba(0xFFFFFF, 0.08);

        let cur_h = self.cur_h.max(MARGIN + BAR_H + BOTTOM_PAD);
        let card_h = (cur_h - MARGIN - BOTTOM_PAD).max(BAR_H);
        let card_bottom = MARGIN + card_h;

        // Shadow + flat card whose height animates between the compact bar and
        // the full results panel.
        for i in (0..7).rev() {
            let grow = i as f32 * 2.2;
            let a = 0.032 * (1.0 - i as f32 / 8.0);
            r.fill_rrect(
                MARGIN - grow,
                MARGIN - grow + 8.0,
                CARD_W + grow * 2.0,
                card_h + grow * 2.0,
                18.0 + grow,
                Color::rgba(0x000000, a),
            );
        }
        r.fill_rrect(MARGIN, MARGIN, CARD_W, card_h, 18.0, Color::rgb(0x1E1E20));
        r.stroke_rrect(
            MARGIN + 0.5,
            MARGIN + 0.5,
            CARD_W - 1.0,
            card_h - 1.0,
            17.5,
            1.0,
            Color::rgba(0xFFFFFF, 0.10),
            false,
        );

        // Search field row.
        let bar_cy = MARGIN + BAR_H * 0.5;
        let sx = MARGIN + 22.0;
        r.fill_circle(sx + 6.0, bar_cy, 5.2, dim);
        r.fill_circle(sx + 6.0, bar_cy, 3.4, Color::rgb(0x1E1E20));
        r.line(sx + 10.0, bar_cy + 4.0, sx + 14.5, bar_cy + 8.5, 1.7, dim);
        let tx = sx + 28.0;
        let tw = CARD_W - 74.0;
        let q = self.query.as_str();
        if q.is_empty() {
            r.text_cy(
                "Файлы, приложения, команды · mods — магазин модов",
                tx,
                bar_cy,
                tw,
                14.5,
                450,
                Align::Left,
                dim,
            );
        } else {
            r.text_cy(q, tx, bar_cy, tw, 14.5, 500, Align::Left, text);
        }
        let caret_x = if q.is_empty() {
            tx
        } else {
            tx + r.text_width(q, 14.5, 500)
        };
        if !q.is_empty()
            && (Instant::now().duration_since(self.opened_at).as_secs_f32() * 1.9).fract() < 0.58
        {
            r.fill_rect(caret_x + 1.0, bar_cy - 10.0, 1.6, 20.0, Color::rgba(0xFFFFFF, 0.78));
        }

        let exp = self.expand_t.clamp(0.0, 1.0);
        if exp <= 0.004 {
            self.vis_rows = VISIBLE_ROWS;
            self.row_hits.clear();
            return;
        }

        // Everything below the search bar lives inside the card and is clipped
        // to it, so early animation frames never draw outside the rounded box.
        r.push_axis_clip(MARGIN + 1.0, MARGIN + BAR_H, CARD_W - 2.0, (card_h - BAR_H).max(0.0));
        let divider_y = MARGIN + BAR_H;
        r.fill_rect(
            MARGIN + 1.0,
            divider_y,
            CARD_W - 2.0,
            1.0,
            Color::rgba(0xFFFFFF, 0.08 * exp),
        );

        let header_y = MARGIN + 66.0;
        let list_top = MARGIN + 86.0;
        let footer_line = card_bottom - 40.0;
        let fy = footer_line + 12.0;
        let avail = (footer_line - list_top).max(0.0);
        let vis = ((avail / ROW_H).floor() as usize).clamp(1, VISIBLE_ROWS);
        self.vis_rows = vis;

        // Section header.
        let header = "РЕЗУЛЬТАТЫ";
        r.text(
            header,
            MARGIN + 24.0,
            header_y,
            200.0,
            14.0,
            8.6,
            700,
            Align::Left,
            dim,
        );
        let (indices_done, _file_total) = if let Ok(g) = self.files.try_lock() {
            (g.done, g.files.len())
        } else {
            (true, self.file_count.load(Ordering::Relaxed))
        };
        let status = if !indices_done {
            format!(
                "Индексация: {}…",
                self.file_count.load(Ordering::Relaxed)
            )
        } else {
            format!("Найдено: {}", self.rows.len())
        };
        r.text(
            &status,
            MARGIN + CARD_W - 284.0,
            header_y,
            260.0,
            14.0,
            8.8,
            500,
            Align::Right,
            dim,
        );

        // Rows.
        self.row_hits.clear();
        let row_x = MARGIN + 8.0;
        let row_w = CARD_W - 16.0;
        if self.rows.is_empty() {
            if avail > 24.0 {
                let msg = if !indices_done {
                    "Файлы ещё индексируются — приложения и команды уже доступны"
                } else {
                    "Ничего не найдено"
                };
                let msg_y = list_top + ((avail - 22.0) * 0.5).max(0.0);
                r.text(
                    msg,
                    MARGIN + 24.0,
                    msg_y,
                    CARD_W - 48.0,
                    22.0,
                    11.0,
                    500,
                    Align::Center,
                    muted,
                );
            }
        } else {
            let start = self.scroll.min(self.rows.len().saturating_sub(1));
            let end = (start + vis).min(self.rows.len());
            for i in start..end {
                let row = &self.rows[i];
                let vy = list_top + (i - start) as f32 * ROW_H;
                let selected = i == self.sel;
                let hovered = self.hover == Some(i);
                if selected {
                    r.fill_rrect(
                        row_x,
                        vy + 1.0,
                        row_w,
                        ROW_H - 4.0,
                        10.0,
                        Color::rgba(0xFFFFFF, 0.085),
                    );
                    r.stroke_rrect(
                        row_x + 0.5,
                        vy + 1.5,
                        row_w - 1.0,
                        ROW_H - 5.0,
                        9.5,
                        1.0,
                        Color::rgba(0xFFFFFF, 0.14),
                        false,
                    );
                } else if hovered {
                    r.fill_rrect(
                        row_x,
                        vy + 1.0,
                        row_w,
                        ROW_H - 4.0,
                        10.0,
                        Color::rgba(0xFFFFFF, 0.045),
                    );
                }
                let bx = row_x + 12.0;
                let by = vy + 8.0;
                let bs = 30.0;
                let mut drew_icon = false;
                if let Some(path) = &row.icon {
                    if !r.process_icon_known(path) {
                        let hicon = system::file_icon(path);
                        r.load_process_icon(path, hicon);
                    }
                    if r.has_process_icon(path) {
                        r.draw_process_icon(path, bx, by, bs, 1.0);
                        drew_icon = true;
                    }
                }
                if !drew_icon {
                    let (badge_bg, badge_fg) = match row.kind {
                        Kind::Command => (Color::rgba(0xFFFFFF, 0.13), text),
                        Kind::App => (Color::rgba(0xFFFFFF, 0.09), Color::rgba(0xFFFFFF, 0.92)),
                        Kind::File => (Color::rgba(0xFFFFFF, 0.065), Color::rgba(0xFFFFFF, 0.72)),
                    };
                    r.fill_rrect(bx, by, bs, bs, 9.0, badge_bg);
                    let letter = row
                        .title
                        .chars()
                        .next()
                        .map(|c| c.to_uppercase().to_string())
                        .unwrap_or_else(|| "?".to_string());
                    r.text(
                        &letter,
                        bx,
                        by + 7.0,
                        bs,
                        16.0,
                        10.4,
                        700,
                        Align::Center,
                        badge_fg,
                    );
                }
                let text_x = bx + bs + 12.0;
                let text_w = row_w - (text_x - row_x) - 112.0;
                r.text(
                    &row.title,
                    text_x,
                    vy + 6.0,
                    text_w,
                    18.0,
                    11.2,
                    600,
                    Align::Left,
                    if selected { text } else { Color::rgba(0xFFFFFF, 0.88) },
                );
                r.text(
                    &row.sub,
                    text_x,
                    vy + 24.0,
                    text_w,
                    16.0,
                    9.0,
                    450,
                    Align::Left,
                    muted,
                );
                r.text(
                    row.kind.label(),
                    row_x + row_w - 108.0,
                    vy + 17.0,
                    94.0,
                    16.0,
                    8.8,
                    500,
                    Align::Right,
                    dim,
                );
                self.row_hits.push((i, row_x, vy + 1.0, row_w, ROW_H - 4.0));
            }
            if self.rows.len() > vis && avail > ROW_H {
                let track_x = MARGIN + CARD_W - 9.0;
                let track_y = list_top + 4.0;
                let track_h = (avail - 8.0).max(20.0);
                r.fill_rrect(track_x, track_y, 3.0, track_h, 1.5, Color::rgba(0xFFFFFF, 0.04));
                let thumb_h = (track_h * vis as f32 / self.rows.len() as f32).clamp(28.0, track_h);
                let max_scroll = self.rows.len() - vis;
                let ty = track_y
                    + (track_h - thumb_h) * (self.scroll as f32 / max_scroll.max(1) as f32);
                r.fill_rrect(track_x, ty, 3.0, thumb_h, 1.5, Color::rgba(0xFFFFFF, 0.30));
            }
        }

        // Footer (appears once the panel has grown enough to hold it).
        if footer_line > list_top + 20.0 {
            r.fill_rect(MARGIN + 1.0, footer_line, CARD_W - 2.0, 1.0, line);
            r.text(
                "Быстрый запуск",
                MARGIN + 24.0,
                fy,
                180.0,
                18.0,
                9.2,
                600,
                Align::Left,
                muted,
            );
            let hot = pretty_hotkey(&app.settings.quick_hotkey);
            let hw = r.text_width(&hot, 8.8, 600) + 18.0;
            let hx = MARGIN + 130.0;
            r.fill_rrect(hx, fy - 1.0, hw, 20.0, 6.0, Color::rgba(0xFFFFFF, 0.07));
            r.stroke_rrect(
                hx + 0.5,
                fy - 0.5,
                hw - 1.0,
                19.0,
                5.5,
                1.0,
                Color::rgba(0xFFFFFF, 0.10),
                false,
            );
            r.text(
                &hot,
                hx,
                fy + 2.0,
                hw,
                15.0,
                8.8,
                600,
                Align::Center,
                Color::rgba(0xFFFFFF, 0.82),
            );
            r.text(
                "↑↓ выбрать · Enter открыть · Ctrl+Enter показать в папке · Esc закрыть",
                MARGIN + CARD_W - 520.0,
                fy + 1.0,
                496.0,
                16.0,
                8.6,
                450,
                Align::Right,
                dim,
            );
        }
        r.pop_axis_clip();
    }
}

fn pointer(l: LPARAM, scale: f32) -> (f32, f32) {
    let x = (l.0 as i32 & 0xFFFF) as i16 as f32 / scale;
    let y = ((l.0 >> 16) as i32 & 0xFFFF) as i16 as f32 / scale;
    (x, y)
}

/// Set the calling thread's keyboard layout to the one the user was typing in
/// before the palette opened.
unsafe fn inherit_layout(hkl: HKL) {
    if !hkl.0.is_null() {
        let _ = ActivateKeyboardLayout(hkl, ACTIVATE_KEYBOARD_LAYOUT_FLAGS(0));
    }
}

/// Switch to the next installed keyboard layout.
unsafe fn cycle_layout() {
    let cur = GetKeyboardLayout(0);
    let n = windows::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayoutList(None);
    if n <= 1 {
        return;
    }
    let mut list: Vec<HKL> = (0..n).map(|_| HKL(null_mut())).collect();
    let got = windows::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayoutList(Some(&mut list));
    if got <= 1 {
        return;
    }
    let idx = list.iter().position(|h| h.0 == cur.0).unwrap_or(0);
    let next = list[(idx + 1) % list.len()];
    let _ = ActivateKeyboardLayout(next, ACTIVATE_KEYBOARD_LAYOUT_FLAGS(0));
}

impl Quick {
    fn hit_row(&self, x: f32, y: f32) -> Option<usize> {
        self.row_hits
            .iter()
            .find(|(_, rx, ry, rw, rh)| x >= *rx && x <= *rx + *rw && y >= *ry && y <= *ry + *rh)
            .map(|(i, _, _, _, _)| *i)
    }

    fn set_query(&mut self, app: &App, q: String) {
        self.query = q.chars().take(80).collect();
        self.sel = 0;
        self.scroll = 0;
        self.hover = None;
        self.rebuild_rows(app);
        self.dirty = true;
    }
}

unsafe extern "system" fn quick_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if QUIK.is_null() {
        return DefWindowProcW(hwnd, msg, w, l);
    }
    let q = &mut *QUIK;
    match msg {
        WM_PAINT => {
            let _ = windows::Win32::Graphics::Gdi::ValidateRect(hwnd, None);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_CLOSE => {
            q.close();
            LRESULT(0)
        }
        WM_INPUTLANGCHANGE => DefWindowProcW(hwnd, msg, w, l),
        WM_KILLFOCUS | WM_ACTIVATE if msg == WM_KILLFOCUS || (w.0 & 0xFFFF) == 0 => {
            if q.open {
                q.close();
            }
            LRESULT(0)
        }
        WM_CHAR => {
            if Q_APP.is_null() {
                return LRESULT(0);
            }
            let app = &*Q_APP;
            let ch = w.0 as u32;
            if ch == 8 {
                let mut s = q.query.clone();
                s.pop();
                q.set_query(app, s);
            } else if ch >= 32 && ch != 127 {
                let c = char::from_u32(ch);
                if let Some(c) = c {
                    let mut s = q.query.clone();
                    s.push(c);
                    q.set_query(app, s);
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if Q_APP.is_null() {
                return LRESULT(0);
            }
            let app = &mut *Q_APP;
            let key = w.0 as u16;
            let alt_down = GetKeyState(0x12) < 0;
            let shift_down = GetKeyState(VK_SHIFT.0 as i32) < 0;
            let ctrl_down = GetKeyState(VK_CONTROL.0 as i32) < 0;
            let ctrl = ctrl_down;
            let shift = shift_down;
            // Language switch combo: let the system try first, but remember
            // the combo so the tick can switch the layout if the system did
            // not (custom windows often miss the shell hotkey).
            let lang_combo = (matches!(key, 0x10 | 0x12) && alt_down && shift_down)
                || (matches!(key, 0x10 | 0x11) && ctrl_down && shift_down);
            if lang_combo {
                q.lang_pending = true;
                q.lang_before = GetKeyboardLayout(0).0 as usize;
                q.lang_at = Instant::now() + Duration::from_millis(140);
                return LRESULT(0);
            }
            // Modifier keys, Shift, Alt, Space fall through to DefWindowProc so
            // the system language-switch hotkeys (Win+Space) keep working.
            let handled = match key {
                0x1B => {
                    q.close();
                    true
                }
                0x0D => {
                    let reveal = ctrl || shift;
                    q.launch(app, q.sel, reveal);
                    true
                }
                0x26 => {
                    if !q.rows.is_empty() {
                        if q.sel == 0 {
                            q.sel = q.rows.len() - 1;
                        } else {
                            q.sel -= 1;
                        }
                        q.clamp_selection();
                        q.dirty = true;
                    }
                    true
                }
                0x28 => {
                    if !q.rows.is_empty() {
                        q.sel = (q.sel + 1) % q.rows.len();
                        q.clamp_selection();
                        q.dirty = true;
                    }
                    true
                }
                0x21 => {
                    q.sel = q.sel.saturating_sub(VISIBLE_ROWS);
                    q.clamp_selection();
                    q.dirty = true;
                    true
                }
                0x22 => {
                    if !q.rows.is_empty() {
                        q.sel = (q.sel + VISIBLE_ROWS).min(q.rows.len() - 1);
                    }
                    q.clamp_selection();
                    q.dirty = true;
                    true
                }
                0x56 if ctrl => {
                    if let Some(t) = system::read_clipboard_text(hwnd) {
                        let clean: String = t.chars().filter(|c| *c != '\r' && *c != '\n').collect();
                        q.set_query(app, clean);
                    }
                    true
                }
                _ => false,
            };
            if handled {
                LRESULT(0)
            } else {
                // Modifier keys and everything unhandled (including Alt+Shift /
                // Ctrl+Shift / Win+Space) goes to the default proc, so the
                // system language-switch hotkeys keep working.
                DefWindowProcW(hwnd, msg, w, l)
            }
        }
        WM_KEYUP | WM_SYSKEYUP => {
            let key = w.0 as u16;
            if matches!(key, 0x10 | 0x11 | 0x12) && q.lang_pending {
                // Wait briefly after releasing the modifiers so the system
                // switch (if any) lands before we decide to switch ourselves.
                q.lang_at = Instant::now() + Duration::from_millis(25);
            }
            DefWindowProcW(hwnd, msg, w, l)
        }
        WM_MOUSEMOVE => {
            let (x, y) = pointer(l, q.scale);
            let hover = q.hit_row(x, y);
            if hover != q.hover {
                q.hover = hover;
                if let Some(i) = hover {
                    if i != q.sel {
                        q.sel = i;
                        q.clamp_selection();
                    }
                }
                q.dirty = true;
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            if Q_APP.is_null() {
                return LRESULT(0);
            }
            let app = &mut *Q_APP;
            let (x, y) = pointer(l, q.scale);
            if let Some(i) = q.hit_row(x, y) {
                q.launch(app, i, false);
            } else if x < MARGIN || x > W - MARGIN || y < MARGIN || y > H - MARGIN {
                q.close();
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((w.0 >> 16) & 0xFFFF) as i16 as i32;
            if delta != 0 && !q.rows.is_empty() {
                let step = if delta > 0 { -1 } else { 1 };
                let ns = (q.scroll as i32 + step).max(0) as usize;
                let max_scroll = q.rows.len().saturating_sub(VISIBLE_ROWS);
                q.scroll = ns.min(max_scroll);
                q.sel = (q.scroll + 0).min(q.rows.len() - 1);
                q.clamp_selection();
                q.dirty = true;
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

pub fn open(app: &mut App) {
    unsafe {
        if QUIK.is_null() {
            QUIK = Box::into_raw(Box::new(Quick::blank()));
        }
        let q = &mut *QUIK;
        Q_APP = app as *mut App;
        let dpi = (GetDpiForSystem() as f32 / 96.0).clamp(1.0, 2.6);
        let scale = dpi * ZOOM;
        q.ensure_renderer(scale);
        if q.hwnd.0.is_null() {
            let hinstance = win_class();
            let sw = GetSystemMetrics(SM_CXSCREEN);
            let sh = GetSystemMetrics(SM_CYSCREEN);
            let wpx = (W * scale).round() as i32;
            let hpx = (H * scale).round() as i32;
            let x = (sw - wpx) / 2;
            let y = ((sh as f32 * 0.16) as i32).max(20);
            if let Ok(hwnd) = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                w!("MellowBarQuick"),
                w!("MellowBar — Быстрый запуск"),
                WS_POPUP,
                x,
                y,
                wpx,
                hpx,
                None,
                None,
                hinstance,
                None,
            ) {
                q.hwnd = hwnd;
                let _ = SendMessageW(
                    hwnd,
                    WM_SETICON,
                    WPARAM(ICON_BIG as usize),
                    LPARAM(Q_ICONS.0 .0 as isize),
                );
                let _ = SendMessageW(
                    hwnd,
                    WM_SETICON,
                    WPARAM(ICON_SMALL as usize),
                    LPARAM(Q_ICONS.1 .0 as isize),
                );
            }
        }
        if q.hwnd.0.is_null() {
            Q_APP = null_mut();
            return;
        }
        if q.apps.is_empty() {
            q.apps = scan_apps();
        }
        // Inherit the keyboard layout of the window the user came from, so
        // typing in the palette starts in the same language.
        let prev_layout = {
            let fg = GetForegroundWindow();
            if fg.0.is_null() || fg == q.hwnd {
                HKL(null_mut())
            } else {
                let tid = GetWindowThreadProcessId(fg, None);
                GetKeyboardLayout(tid)
            }
        };
        if !q.index_started {
            q.index_started = true;
            start_file_index(
                q.files.clone(),
                q.file_count.clone(),
                Arc::new(AtomicBool::new(false)),
            );
        }
        q.open = true;
        q.closing = false;
        q.open_t = 0.0;
        q.opened_at = Instant::now();
        q.next_blink = Instant::now();
        q.next_index_poll = Instant::now();
        q.query.clear();
        q.lang_pending = false;
        q.lbtn_down = false;
        q.expand_t = 0.0;
        q.vis_rows = VISIBLE_ROWS;
        q.cur_h = MARGIN + BAR_H + BOTTOM_PAD;
        q.sel = 0;
        q.scroll = 0;
        q.hover = None;
        q.dirty = true;
        q.last = Instant::now();
        q.rebuild_rows(app);
        q.render(app);
        let _ = ShowWindow(q.hwnd, SW_SHOW);
        // Make sure the palette gets the keyboard even when another process
        // was foreground before the global hotkey fired.
        let fg = GetForegroundWindow();
        let fg_tid = GetWindowThreadProcessId(fg, None);
        let cur_tid = GetCurrentThreadId();
        let _ = AttachThreadInput(cur_tid, fg_tid, true);
        let _ = SetForegroundWindow(q.hwnd);
        let _ = SetFocus(q.hwnd);
        let _ = AttachThreadInput(cur_tid, fg_tid, false);
        inherit_layout(prev_layout);
        q.has_fg = GetForegroundWindow() == q.hwnd;
        q.activity();
    }
}

impl Quick {
    fn activity(&mut self) {
        // Keeps the blink timer phase aligned with reopening.
        self.opened_at = Instant::now();
    }
}

pub fn close_if_open() {
    unsafe {
        if !QUIK.is_null() {
            let q = &mut *QUIK;
            if q.open {
                q.close();
            }
        }
    }
}

pub fn tick(app: &mut App) {
    unsafe {
        if QUIK.is_null() {
            return;
        }
        let q = &mut *QUIK;
        if !q.open {
            return;
        }
        let now = Instant::now();
        q.dt = now.duration_since(q.last).as_secs_f32().clamp(0.0, 0.1);
        q.last = now;
        if q.lang_pending && now >= q.lang_at {
            q.lang_pending = false;
            let cur = GetKeyboardLayout(0).0 as usize;
            if cur == q.lang_before {
                cycle_layout();
            }
        }
        // Compact search bar expands into the results list as soon as there is
        // a query, and folds back when the query is cleared.
        let ex_target = if q.closing || q.query.trim().is_empty() { 0.0 } else { 1.0 };
        if (q.expand_t - ex_target).abs() > 0.001 {
            let dur = if ex_target > q.expand_t { 0.13 } else { 0.10 };
            let step = q.dt / dur;
            if q.expand_t < ex_target {
                q.expand_t = (q.expand_t + step).min(ex_target);
            } else {
                q.expand_t = (q.expand_t - step).max(ex_target);
            }
            q.dirty = true;
        } else {
            q.expand_t = ex_target;
        }
        let target = if q.closing { 0.0 } else { 1.0 };
        // Clicking anywhere outside the palette dismisses it, regardless of
        // how focus was moved to the other window.
        // Clicking anywhere outside the palette dismisses it. Two triggers:
        // losing the foreground (click on another window / taskbar / Alt+Tab)
        // and a mouse press outside the palette rect while focus was not moved
        // by the system (layered tool windows sometimes skip WM_KILLFOCUS).
        if q.open && !q.closing {
            if q.has_fg && q.open_t > 0.3 && GetForegroundWindow() != q.hwnd {
                q.close();
            }
            let down = (GetAsyncKeyState(0x01) as u16 & 0x8000) != 0;
            if down && !q.lbtn_down {
                let mut pt = POINT::default();
                if GetCursorPos(&mut pt).is_ok() {
                    let mut rc = RECT::default();
                    if GetWindowRect(q.hwnd, &mut rc).is_ok()
                        && (pt.x < rc.left || pt.x >= rc.right || pt.y < rc.top || pt.y >= rc.bottom)
                    {
                        q.close();
                    }
                }
            }
            q.lbtn_down = down;
        }
        if (q.open_t - target).abs() > 0.0005 {
            let k = 1.0 - (-q.dt / 0.075).exp();
            q.open_t += (target - q.open_t) * k;
            if (target - q.open_t).abs() < 0.004 {
                q.open_t = target;
            }
            q.dirty = true;
        } else {
            q.open_t = target;
        }
        if q.closing && q.open_t <= 0.004 {
            q.open = false;
            q.closing = false;
            if !q.hwnd.0.is_null() {
                let _ = ShowWindow(q.hwnd, SW_HIDE);
            }
            q.query.clear();
            q.rows.clear();
            q.row_hits.clear();
            Q_APP = null_mut();
            return;
        }
        // While the file index is still filling, refresh results periodically.
        if now >= q.next_index_poll {
            q.next_index_poll = now + Duration::from_millis(260);
            let indexing = q
                .files
                .try_lock()
                .map(|g| !g.done)
                .unwrap_or(true);
            if indexing || !q.query.trim().is_empty() {
                q.rebuild_rows(app);
                q.dirty = true;
            }
        }
        if now >= q.next_blink {
            q.next_blink = now + Duration::from_millis(120);
            q.dirty = true;
        }
        if q.dirty {
            q.render(app);
        }
    }
}

pub fn destroy() {
    unsafe {
        if QUIK.is_null() {
            return;
        }
        let q = Box::from_raw(QUIK);
        QUIK = null_mut();
        Q_APP = null_mut();
        if !q.hwnd.0.is_null() {
            let _ = DestroyWindow(q.hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_roundtrip() {
        let (m, vk) = parse_hotkey("Alt+Space").unwrap();
        assert_eq!(m, 0x0001);
        assert_eq!(vk, 0x20);
        assert_eq!(pretty_hotkey("Alt+Space"), "Alt + Space");
        let s = hotkey_from_key(0x4B, true, true, false, false).unwrap();
        assert_eq!(s, "Ctrl+Alt+K");
        assert_eq!(parse_hotkey(&s), Some((0x0002 | 0x0001, 0x4B)));
        assert!(hotkey_from_key(b'A' as u16, false, false, false, false).is_none());
    }
}
