// System integration: privacy indicators, metrics, clipboard, autostart,
// fullscreen detection and settings persistence.

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Win32::Media::MediaFoundation::{
    IMFSensorActivitiesReport, IMFSensorActivitiesReportCallback,
    IMFSensorActivitiesReportCallback_Impl,
};
use windows::Win32::Media::Audio::{
    PlaySoundW, SND_ALIAS, SND_ASYNC, SND_FILENAME, SND_NODEFAULT, SND_SYSTEM,
};
use windows::core::{w, PCWSTR};

use windows::Win32::Foundation::{BOOL, CloseHandle, FILETIME, HANDLE, HGLOBAL, HWND, LPARAM, POINT, RECT, SYSTEMTIME, WIN32_ERROR};
use windows::Win32::Globalization::{GetLocaleInfoW, LOCALE_ITIME, LOCALE_USER_DEFAULT};
use windows::Win32::Devices::Display::{
    DestroyPhysicalMonitors, GetMonitorBrightness, GetNumberOfPhysicalMonitorsFromHMONITOR,
    GetPhysicalMonitorsFromHMONITOR, GetVCPFeatureAndVCPFeatureReply, SetMonitorBrightness,
    SetVCPFeature, PHYSICAL_MONITOR,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayDevicesW, EnumDisplayMonitors, GetMonitorInfoW, MonitorFromWindow, DISPLAY_DEVICEW,
    HDC, HMONITOR, MONITORINFO, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, IF_TYPE_TUNNEL, MIB_IF_TABLE2};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::Ole::CF_HDROP;
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::SystemInformation::{GetLocalTime, GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, GetSystemTimes, OpenProcess, QueryFullProcessImageNameW,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetForegroundWindow, GetWindowRect, GetWindowTextLengthW,
    GetWindowThreadProcessId, IsWindowVisible, SetForegroundWindow, SetWindowPos, ShowWindow,
    HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE, SWP_NOACTIVATE, SW_RESTORE, SW_SHOWNORMAL,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, GetKeyboardLayout, VK_LBUTTON};
use windows::Win32::UI::Shell::{
    DROPFILES, SHGetFileInfoW, SHFILEINFOW, ShellExecuteW, SHGFI_ICON, SHGFI_LARGEICON,
    SHGFI_USEFILEATTRIBUTES,
};
use windows::Win32::Storage::FileSystem::FileTimeToLocalFileTime;
use windows::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhOpenQueryW, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_MORE_DATA,
};
use windows::Win32::System::Time::FileTimeToSystemTime;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum IslandShape {
    Notch,
    Capsule,
}

/// Overall look of the island. `Liquid` keeps the same content but deforms the
/// whole body with a springy jelly simulation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum IslandSkin {
    Static,
    Liquid,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum IslandTheme {
    Dark,
    Light,
    Auto,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TimeFormat {
    Auto,
    TwentyFour,
    Twelve,
}

/// Which OpenAI-compatible endpoint style the chat uses.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AiMode {
    ChatCompletions,
    Responses,
}

/// Browsers that can be added to the "hide island in these apps" list with one click.
pub const BROWSER_PROCESSES: &[&str] = &[
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "brave.exe",
    "opera.exe",
    "opera_gx.exe",
    "vivaldi.exe",
    "arc.exe",
    "librewolf.exe",
    "thorium.exe",
    "yandex.exe",
];

/// Default orange accent, also used when `accent=` is missing from disk.
pub const DEFAULT_ACCENT: u32 = 0xFF9F0A;

pub struct Settings {
    pub autostart: bool,
    pub hide_in_games: bool,
    /// Hide the island while one of `excluded_apps` owns the foreground.
    pub hide_for_apps: bool,
    pub excluded_apps: Vec<String>,
    pub shape: IslandShape,
    pub skin: IslandSkin,
    pub theme: IslandTheme,
    /// Custom island colour. `None` means "use the selected theme".
    pub island_color: Option<u32>,
    /// Accent colour for highlights, selections and control fills.
    pub accent_color: u32,
    /// Island background opacity in percent (40..=100).
    pub opacity: u32,
    /// Frost the desktop behind the translucent island. With this off the
    /// island still lets the wallpaper through, but no screen capture runs.
    pub island_blur: bool,
    /// Settings window background opacity in percent (55..=100).
    pub window_opacity: u32,
    /// Frost the desktop behind the settings window.
    pub window_blur: bool,
    /// Show a clock in the collapsed capsule when no media is playing.
    pub clock_in_island: bool,
    /// Include seconds in that clock.
    pub clock_seconds: bool,
    pub time_format: TimeFormat,
    /// Show the battery percentage in the collapsed capsule.
    pub battery_in_island: bool,
    /// Hide the microphone/camera dots while the collapsed island is idle
    /// (they come back as soon as the cursor touches the island).
    pub hide_idle_dots: bool,
    /// Bitmask over `Tab::TABS` indices. A set bit means that tab is hidden
    /// from the expanded island; zero keeps every tab visible.
    pub hidden_tabs: u32,
    /// Show the shortcut dock at the bottom of the music page.
    pub dock_enabled: bool,
    /// Shortcut files (.lnk/.exe) pinned to that dock, in display order.
    pub dock: Vec<String>,
    /// How long the cursor must rest on the collapsed island before it opens.
    pub open_delay_ms: u32,
    /// How long the island waits after the cursor leaves before collapsing.
    pub close_delay_ms: u32,
    /// Equalizer reaction strength, in percent (20..=200).
    pub eq_gain: u32,
    /// Interface scale in percent (80..=200). Multiplies the system DPI so the
    /// whole island, its text and icons can be made larger on small text.
    pub ui_scale: u32,
    /// Expanded island width in percent (100..=160). 100 keeps the classic
    /// 460 px panel; higher values make the island wider without scaling text.
    pub width: u32,
    /// City shown on the Weather tab; resolved by Open-Meteo on each refresh.
    pub weather_city: String,
    /// GitHub repository (`owner/name`) that publishes builds for the
    /// built-in updater. Empty disables the automatic check.
    pub update_repo: String,
    /// Discord application id for the real voice feed. Empty shows setup.
    pub discord_client_id: String,
    /// OAuth2 access token returned by Discord, kept between launches.
    pub discord_token: String,
    /// OAuth2 refresh token (may be empty for public clients).
    pub discord_refresh: String,
    /// Unix time when the access token expires (0 = unknown).
    pub discord_expires: u64,
    /// Base URL of an OpenAI-compatible API, e.g. https://api.openai.com/v1.
    pub ai_base: String,
    pub ai_key: String,
    pub ai_model: String,
    pub ai_mode: AiMode,
    /// System prompt sent before the conversation.
    pub ai_system: String,
    /// Root folder the agent may read and edit. Empty means the process CWD.
    pub ai_workspace: String,
    /// Let the assistant call file/command tools.
    pub ai_agent: bool,
    /// Ask before running commands or deleting files.
    pub ai_confirm: bool,
    /// Nickname shown on the first-run welcome card.
    pub nickname: String,
    /// Set once the first-run welcome has finished.
    pub welcome_seen: bool,
    /// Last height of the resizable chat page, in logical pixels.
    pub chat_panel_h: u32,
    /// Gentle snowfall inside the expanded island.
    pub new_year_snow: bool,
    /// String of coloured lights around the island edge.
    pub new_year_garland: bool,
    /// Global quick-launch palette (applications, files and commands).
    pub quick_launcher: bool,
    /// Hotkey that opens the palette, e.g. `Alt+Space`.
    pub quick_hotkey: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            autostart: false,
            hide_in_games: false,
            hide_for_apps: true,
            excluded_apps: Vec::new(),
            shape: IslandShape::Capsule,
            skin: IslandSkin::Static,
            theme: IslandTheme::Dark,
            island_color: None,
            accent_color: DEFAULT_ACCENT,
            opacity: 100,
            island_blur: false,
            window_opacity: 82,
            window_blur: false,
            clock_in_island: true,
            clock_seconds: true,
            time_format: TimeFormat::Auto,
            battery_in_island: false,
            hide_idle_dots: false,
            hidden_tabs: 0,
            dock_enabled: true,
            dock: Vec::new(),
            open_delay_ms: 300,
            close_delay_ms: 800,
            eq_gain: 100,
            ui_scale: 130,
            width: 100,
            weather_city: "Москва".to_string(),
            update_repo: "fenamental/MellowBar".to_string(),
            discord_client_id: String::new(),
            discord_token: String::new(),
            discord_refresh: String::new(),
            discord_expires: 0,
            ai_base: "https://api.openai.com/v1".to_string(),
            ai_key: String::new(),
            ai_model: "gpt-4o-mini".to_string(),
            ai_mode: AiMode::ChatCompletions,
            ai_system: "Ты — полезный ассистент внутри MellowBar. Отвечай кратко, по делу и на русском языке.".to_string(),
            ai_workspace: String::new(),
            ai_agent: true,
            ai_confirm: true,
            nickname: "User".to_string(),
            welcome_seen: false,
            chat_panel_h: 480,
            new_year_snow: true,
            new_year_garland: true,
            quick_launcher: true,
            quick_hotkey: "Alt+Space".to_string(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct BatteryStatus {
    pub percent: u8,
    pub charging: bool,
}

/// Battery charge for the collapsed island. Desktop machines return `None`
/// because they have no battery.
pub fn battery_status() -> Option<BatteryStatus> {
    unsafe {
        let mut status = SYSTEM_POWER_STATUS::default();
        if GetSystemPowerStatus(&mut status).is_err() {
            return None;
        }
        if status.BatteryFlag as u32 & 128 != 0 {
            return None;
        }
        if status.BatteryLifePercent == u8::MAX {
            return None;
        }
        Some(BatteryStatus {
            percent: status.BatteryLifePercent.min(100),
            charging: status.ACLineStatus == 1,
        })
    }
}

/// Local wall-clock time as (hour, minute, second).
pub fn local_time() -> (u32, u32, u32) {
    let st = unsafe { GetLocalTime() };
    (st.wHour as u32, st.wMinute as u32, st.wSecond as u32)
}

/// Whether Windows itself is configured for a 24-hour clock.
pub fn hour_is_24() -> bool {
    let mut buf = [0u16; 4];
    let n = unsafe { GetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_ITIME, Some(&mut buf)) };
    n > 0 && buf[0] == '1' as u16
}

pub fn format_clock(hour: u32, minute: u32, second: u32, seconds: bool, twelve: bool) -> String {
    let (hour, suffix) = if twelve {
        let h = match hour % 12 {
            0 => 12,
            h => h,
        };
        (h, if hour < 12 { " AM" } else { " PM" })
    } else {
        (hour, "")
    };
    if seconds {
        if twelve {
            format!("{}:{:02}:{:02}{}", hour, minute, second, suffix)
        } else {
            format!("{:02}:{:02}:{:02}{}", hour, minute, second, suffix)
        }
    } else if twelve {
        format!("{}:{:02}{}", hour, minute, suffix)
    } else {
        format!("{:02}:{:02}{}", hour, minute, suffix)
    }
}

fn config_path() -> std::path::PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".to_string());
    std::path::PathBuf::from(base).join("MellowBar").join("settings.ini")
}

fn data_dir() -> std::path::PathBuf {
    config_path()
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}

fn clipboard_history_path() -> std::path::PathBuf {
    data_dir().join("clipboard.json")
}

/// Persisted clipboard history: (text, unix seconds when it was copied),
/// newest first.
pub fn load_clipboard_history() -> Vec<(String, u64)> {
    let text = match std::fs::read_to_string(clipboard_history_path()) {
        Ok(text) => text,
        Err(_) => return Vec::new(),
    };
    let mut items: Vec<(String, u64)> = serde_json::from_str(&text).unwrap_or_default();
    items.retain(|(t, _)| !t.is_empty());
    items.truncate(500);
    items
}

pub fn save_clipboard_history(items: &[(String, u64)]) {
    let dir = data_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(text) = serde_json::to_string(items) {
        let _ = std::fs::write(clipboard_history_path(), text);
    }
}

/// One note stored as a plain UTF-8 file under `%APPDATA%\MellowBar\notes`.
#[derive(Clone, Debug)]
pub struct Note {
    pub id: u64,
    pub text: String,
}

fn notes_dir() -> std::path::PathBuf {
    config_path()
        .parent()
        .map(|p| p.join("notes"))
        .unwrap_or_else(|| std::path::PathBuf::from("notes"))
}

pub fn new_note_id() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(1);
    millis.max(1)
}

fn note_path(dir: &std::path::Path, id: u64) -> std::path::PathBuf {
    dir.join(format!("note_{:016x}.txt", id))
}

pub fn load_notes() -> Vec<Note> {
    let dir = notes_dir();
    let mut notes = Vec::new();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return notes;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(hex) = name.strip_prefix("note_").and_then(|n| n.strip_suffix(".txt")) else {
            continue;
        };
        let Ok(id) = u64::from_str_radix(hex, 16) else {
            continue;
        };
        if let Ok(text) = std::fs::read_to_string(&path) {
            notes.push(Note { id, text });
        }
    }
    notes.sort_by_key(|n| n.id);
    notes
}

pub fn save_note(note: &Note) {
    let dir = notes_dir();
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(note_path(&dir, note.id), &note.text);
}

pub fn delete_note(id: u64) {
    let dir = notes_dir();
    let _ = std::fs::remove_file(note_path(&dir, id));
}

/// One saved assistant conversation.
#[derive(Clone, Debug)]
pub struct Chat {
    pub id: u64,
    pub title: String,
    /// Unix seconds of the last change, used for sorting and the history list.
    pub updated: u64,
    pub messages: Vec<crate::ai::ChatMsg>,
}

fn chats_dir() -> std::path::PathBuf {
    data_dir().join("chats")
}

fn chat_path(id: u64) -> std::path::PathBuf {
    chats_dir().join(format!("chat_{:016x}.json", id))
}

fn chat_json(chat: &Chat) -> serde_json::Value {
    serde_json::json!({
        "title": chat.title,
        "updated": chat.updated,
        "messages": chat
            .messages
            .iter()
            .map(crate::ai::ChatMsg::to_json)
            .collect::<Vec<_>>(),
    })
}

/// Load every saved conversation, newest first. Broken files are skipped.
pub fn load_chats() -> Vec<Chat> {
    let dir = chats_dir();
    let mut chats = Vec::new();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return chats;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(hex) = name.strip_prefix("chat_").and_then(|n| n.strip_suffix(".json")) else {
            continue;
        };
        let Ok(id) = u64::from_str_radix(hex, 16) else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        let messages = v["messages"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(crate::ai::ChatMsg::from_json)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        chats.push(Chat {
            id,
            title: v["title"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("Диалог")
                .to_string(),
            updated: v["updated"].as_u64().unwrap_or(0),
            messages,
        });
    }
    chats.sort_by(|a, b| b.updated.cmp(&a.updated));
    chats.truncate(300);
    chats
}

pub fn save_chat(chat: &Chat) {
    let _ = std::fs::create_dir_all(chats_dir());
    if let Ok(text) = serde_json::to_string(&chat_json(chat)) {
        let _ = std::fs::write(chat_path(chat.id), text);
    }
}

pub fn delete_chat(id: u64) {
    let _ = std::fs::remove_file(chat_path(id));
}

/// "5 мин назад" style label for the conversation list.
pub fn chat_age(updated: u64) -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let d = now.saturating_sub(updated);
    if updated == 0 {
        "давно".to_string()
    } else if d < 60 {
        "только что".to_string()
    } else if d < 3600 {
        format!("{} мин назад", d / 60)
    } else if d < 86_400 {
        format!("{} ч назад", d / 3600)
    } else if d < 30 * 86_400 {
        format!("{} дн назад", d / 86_400)
    } else {
        format!("{} мес назад", d / (30 * 86_400))
    }
}

/// Decode one Windows-1251 byte. Returns `None` for the unused 0x98 slot.
fn cp1251_char(b: u8) -> Option<char> {
    Some(match b {
        0x00..=0x7F => b as char,
        0x80 => 'Ђ',
        0x81 => 'Ѓ',
        0x82 => '‚',
        0x83 => 'ѓ',
        0x84 => '„',
        0x85 => '…',
        0x86 => '†',
        0x87 => '‡',
        0x88 => '€',
        0x89 => '‰',
        0x8A => 'Љ',
        0x8B => '‹',
        0x8C => 'Њ',
        0x8D => 'Ќ',
        0x8E => 'Ћ',
        0x8F => 'Џ',
        0x90 => 'ђ',
        0x91 => '‘',
        0x92 => '’',
        0x93 => '“',
        0x94 => '”',
        0x95 => '•',
        0x96 => '–',
        0x97 => '—',
        0x99 => '™',
        0x9A => 'љ',
        0x9B => '›',
        0x9C => 'њ',
        0x9D => 'ќ',
        0x9E => 'ћ',
        0x9F => 'џ',
        0xA0 => ' ',
        0xA1 => 'Ў',
        0xA2 => 'ў',
        0xA3 => 'Ј',
        0xA4 => '¤',
        0xA5 => 'Ґ',
        0xA6 => '¦',
        0xA7 => '§',
        0xA8 => 'Ё',
        0xA9 => '©',
        0xAA => 'Є',
        0xAB => '«',
        0xAC => '¬',
        0xAD => '\u{AD}',
        0xAE => '®',
        0xAF => 'Ї',
        0xB0 => '°',
        0xB1 => '±',
        0xB2 => 'І',
        0xB3 => 'і',
        0xB4 => 'ґ',
        0xB5 => 'µ',
        0xB6 => '¶',
        0xB7 => '·',
        0xB8 => 'ё',
        0xB9 => '№',
        0xBA => 'є',
        0xBB => '»',
        0xBC => 'ј',
        0xBD => 'Ѕ',
        0xBE => 'ѕ',
        0xBF => 'ї',
        0xC0..=0xDF => char::from_u32(0x0410 + (b as u32 - 0xC0))?,
        0xE0..=0xFF => char::from_u32(0x0430 + (b as u32 - 0xE0))?,
        _ => return None,
    })
}

pub fn load_settings() -> Settings {
    let mut s = Settings::default();
    s.autostart = autostart_enabled();
    // Encoded text in an old settings.ini may be mojibake from a lossy
    // round-trip; U+FFFD marks the lost bytes, so fall back to the default
    // instead of showing garbage in the UI.
    fn persisted_text(v: &str) -> Option<String> {
        let v = v.trim();
        if v.is_empty() || v.contains('\u{FFFD}') {
            None
        } else {
            Some(v.to_string())
        }
    }
    // cp1251 letters that are not used in Russian. Seeing them means the value
    // is mojibake from a lossy re-encoding, not real user text.
    fn looks_mojibake(v: &str) -> bool {
        v.chars().any(|c| {
            matches!(
                c,
                '\u{0402}' | '\u{0403}' | '\u{0405}' | '\u{0408}' | '\u{0409}' | '\u{040A}'
                    | '\u{040B}' | '\u{040C}' | '\u{040E}' | '\u{040F}' | '\u{0452}' | '\u{0453}'
                    | '\u{0455}' | '\u{0458}' | '\u{0459}' | '\u{045A}' | '\u{045B}' | '\u{045C}'
                    | '\u{045E}' | '\u{045F}'
            )
        })
    }
    // Old builds wrote cp1251 bytes that were later decoded as Latin-1, so the
    // bytes survive as U+00xx. Turning them back into cp1251 restores the text.
    fn repair_legacy_cyrillic(v: &str) -> Option<String> {
        if v.is_empty() || !v.chars().all(|c| (c as u32) <= 0xFF) {
            return None;
        }
        let mut out = String::with_capacity(v.len());
        for c in v.chars() {
            out.push(cp1251_char(c as u8)?);
        }
        // Only accept a mostly-Cyrillic result, so a real Latin name with
        // accents (e.g. "Müller") is not "repaired" into nonsense.
        let total = out.chars().filter(|c| !c.is_whitespace()).count();
        let cyr = out
            .chars()
            .filter(|c| ('\u{0400}'..='\u{04FF}').contains(c))
            .count();
        if cyr >= 3 && cyr * 2 >= total {
            Some(out)
        } else {
            None
        }
    }
    if let Ok(text) = std::fs::read_to_string(config_path()) {
        for line in text.lines() {
            if let Some(v) = line.strip_prefix("hide_in_games=") {
                s.hide_in_games = v.trim() == "1";
            }
            if let Some(v) = line.strip_prefix("autostart=") {
                s.autostart = v.trim() == "1";
            }
            if let Some(v) = line.strip_prefix("hide_for_apps=") {
                s.hide_for_apps = v.trim() != "0";
            }
            if let Some(v) = line.strip_prefix("apps=") {
                s.excluded_apps = v
                    .split('|')
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(|p| p.to_ascii_lowercase())
                    .collect();
            }
            if let Some(v) = line.strip_prefix("shape=") {
                s.shape = match v.trim() {
                    "notch" => IslandShape::Notch,
                    _ => IslandShape::Capsule,
                };
            }
            if let Some(v) = line.strip_prefix("skin=") {
                s.skin = match v.trim() {
                    "liquid" => IslandSkin::Liquid,
                    // `glass` was a removed skin; old configs fall back to the
                    // regular island, which now has blurred transparency.
                    _ => IslandSkin::Static,
                };
            }
            if let Some(v) = line.strip_prefix("theme=") {
                s.theme = match v.trim() {
                    "light" => IslandTheme::Light,
                    "auto" => IslandTheme::Auto,
                    _ => IslandTheme::Dark,
                };
            }
            if let Some(v) = line.strip_prefix("color=") {
                let v = v.trim();
                s.island_color = if v.is_empty() || v.eq_ignore_ascii_case("none") {
                    None
                } else {
                    u32::from_str_radix(v.trim_start_matches('#'), 16).ok()
                };
            }
            if let Some(v) = line.strip_prefix("accent=") {
                if let Ok(hex) = u32::from_str_radix(v.trim().trim_start_matches('#'), 16) {
                    s.accent_color = hex & 0xFFFFFF;
                }
            }
            if let Some(v) = line.strip_prefix("opacity=") {
                if let Ok(pct) = v.trim().parse::<u32>() {
                    s.opacity = pct.clamp(40, 100);
                }
            }
            if let Some(v) = line.strip_prefix("island_blur=") {
                s.island_blur = v.trim() != "0";
            }
            if let Some(v) = line.strip_prefix("window_opacity=") {
                if let Ok(pct) = v.trim().parse::<u32>() {
                    s.window_opacity = pct.clamp(55, 100);
                }
            }
            if let Some(v) = line.strip_prefix("window_blur=") {
                s.window_blur = v.trim() != "0";
            }
            if let Some(v) = line.strip_prefix("newyear_snow=") {
                s.new_year_snow = v.trim() != "0";
            }
            if let Some(v) = line.strip_prefix("newyear_garland=") {
                s.new_year_garland = v.trim() != "0";
            }
            if let Some(v) = line.strip_prefix("quick_launcher=") {
                s.quick_launcher = v.trim() != "0";
            }
            if let Some(v) = line.strip_prefix("quick_hotkey=") {
                let v = v.trim();
                if !v.is_empty() {
                    s.quick_hotkey = v.to_string();
                }
            }
            if let Some(v) = line.strip_prefix("clock=") {
                s.clock_in_island = v.trim() != "0";
            }
            if let Some(v) = line.strip_prefix("clock_seconds=") {
                s.clock_seconds = v.trim() == "1";
            }
            if let Some(v) = line.strip_prefix("time_format=") {
                s.time_format = match v.trim() {
                    "24" => TimeFormat::TwentyFour,
                    "12" => TimeFormat::Twelve,
                    _ => TimeFormat::Auto,
                };
            }
            if let Some(v) = line.strip_prefix("battery=") {
                s.battery_in_island = v.trim() == "1";
            }
            if let Some(v) = line.strip_prefix("hide_idle_dots=") {
                s.hide_idle_dots = v.trim() == "1";
            }
            if let Some(v) = line.strip_prefix("hidden_tabs=") {
                if let Ok(bits) = v.trim().parse::<u32>() {
                    // Only the nine real tabs can be hidden; Settings stays.
                    s.hidden_tabs = bits & 0x1FF;
                }
            }
            if let Some(v) = line.strip_prefix("dock_enabled=") {
                s.dock_enabled = v.trim() != "0";
            }
            if let Some(v) = line.strip_prefix("dock=") {
                s.dock = v
                    .split('|')
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .take(9)
                    .map(|p| p.to_string())
                    .collect();
            }
            if let Some(v) = line.strip_prefix("open_delay=") {
                if let Ok(ms) = v.trim().parse::<u32>() {
                    s.open_delay_ms = ms.min(2000);
                }
            }
            if let Some(v) = line.strip_prefix("close_delay=") {
                if let Ok(ms) = v.trim().parse::<u32>() {
                    s.close_delay_ms = ms.min(2000);
                }
            }
            if let Some(v) = line.strip_prefix("eq_gain=") {
                if let Ok(gain) = v.trim().parse::<u32>() {
                    s.eq_gain = gain.clamp(20, 200);
                }
            }
            if let Some(v) = line.strip_prefix("ui_scale=") {
                if let Ok(pct) = v.trim().parse::<u32>() {
                    s.ui_scale = pct.clamp(80, 200);
                }
            }
            if let Some(v) = line.strip_prefix("width=") {
                if let Ok(pct) = v.trim().parse::<u32>() {
                    s.width = pct.clamp(100, 160);
                }
            }
            if let Some(v) = line.strip_prefix("weather_city=") {
                if let Some(city) = persisted_text(v) {
                    s.weather_city = repair_legacy_cyrillic(&city).unwrap_or(city);
                }
            }
            if let Some(v) = line.strip_prefix("update_repo=") {
                s.update_repo = v.trim().to_string();
            }
            if let Some(v) = line.strip_prefix("discord_client_id=") {
                s.discord_client_id = v.trim().to_string();
            }
            if let Some(v) = line.strip_prefix("discord_token=") {
                s.discord_token = v.trim().to_string();
            }
            if let Some(v) = line.strip_prefix("discord_refresh=") {
                s.discord_refresh = v.trim().to_string();
            }
            if let Some(v) = line.strip_prefix("discord_expires=") {
                if let Ok(t) = v.trim().parse::<u64>() {
                    s.discord_expires = t;
                }
            }
            if let Some(v) = line.strip_prefix("ai_base=") {
                s.ai_base = v.trim().to_string();
            }
            if let Some(v) = line.strip_prefix("ai_key=") {
                s.ai_key = v.trim().to_string();
            }
            if let Some(v) = line.strip_prefix("ai_model=") {
                s.ai_model = v.trim().to_string();
            }
            if let Some(v) = line.strip_prefix("ai_mode=") {
                s.ai_mode = match v.trim() {
                    "responses" => AiMode::Responses,
                    _ => AiMode::ChatCompletions,
                };
            }
            if let Some(v) = line.strip_prefix("ai_system=") {
                if let Some(prompt) = persisted_text(v) {
                    // Unrecoverable mojibake: keep the built-in prompt.
                    if !looks_mojibake(&prompt) {
                        s.ai_system = unescape_prompt(&prompt);
                    }
                }
            }
            if let Some(v) = line.strip_prefix("ai_workspace=") {
                s.ai_workspace = match persisted_text(v) {
                    Some(path) if !looks_mojibake(&path) => path,
                    _ => String::new(),
                };
            }
            if let Some(v) = line.strip_prefix("ai_agent=") {
                s.ai_agent = v.trim() != "0";
            }
            if let Some(v) = line.strip_prefix("ai_confirm=") {
                s.ai_confirm = v.trim() != "0";
            }
            if let Some(v) = line.strip_prefix("nickname=") {
                if let Some(name) = persisted_text(v) {
                    s.nickname = repair_legacy_cyrillic(&name).unwrap_or(name);
                }
            }
            if let Some(v) = line.strip_prefix("welcome_seen=") {
                s.welcome_seen = v.trim() == "1";
            }
            if let Some(v) = line.strip_prefix("chat_panel_h=") {
                if let Ok(h) = v.trim().parse::<u32>() {
                    s.chat_panel_h = h.clamp(320, 620);
                }
            }
        }
    }
    s
}

/// The system prompt is multiline but the settings file is line based. Store
/// paragraph breaks as `\n` and escape backslashes so the value survives a
/// restart without breaking the parser.
fn escape_prompt(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            _ => out.push(c),
        }
    }
    out
}

fn unescape_prompt(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

pub fn save_settings(s: &Settings) {
    let path = config_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let apps = s.excluded_apps.join("|");
    let shape = match s.shape {
        IslandShape::Notch => "notch",
        IslandShape::Capsule => "capsule",
    };
    let skin = match s.skin {
        IslandSkin::Static => "static",
        IslandSkin::Liquid => "liquid",
    };
    let theme = match s.theme {
        IslandTheme::Dark => "dark",
        IslandTheme::Light => "light",
        IslandTheme::Auto => "auto",
    };
    let color = s
        .island_color
        .map(|c| format!("{:06X}", c))
        .unwrap_or_else(|| "none".to_string());
    let time_format = match s.time_format {
        TimeFormat::Auto => "auto",
        TimeFormat::TwentyFour => "24",
        TimeFormat::Twelve => "12",
    };
    let ai_mode = match s.ai_mode {
        AiMode::ChatCompletions => "chat",
        AiMode::Responses => "responses",
    };
    let ai_base = s.ai_base.replace(['\r', '\n'], " ");
    let ai_key = s.ai_key.replace(['\r', '\n'], " ");
    let ai_model = s.ai_model.replace(['\r', '\n'], " ");
    let ai_system = escape_prompt(&s.ai_system);
    let ai_workspace = s.ai_workspace.replace(['\r', '\n'], " ");
    let nickname = s.nickname.replace(['\r', '\n'], " ");
    let nickname = if nickname.trim().is_empty() {
        "User".to_string()
    } else {
        nickname
    };
    let weather_city = s.weather_city.replace(['\r', '\n'], " ");
    let weather_city = weather_city.trim();
    let weather_city = if weather_city.is_empty() {
        "Москва".to_string()
    } else {
        weather_city.to_string()
    };
    let update_repo = s.update_repo.replace(['\r', '\n'], " ");
    let update_repo = update_repo.trim();
    let discord_client_id = s.discord_client_id.replace(['\r', '\n'], " ");
    let discord_client_id = discord_client_id.trim();
    let discord_token = s.discord_token.replace(['\r', '\n'], " ");
    let discord_refresh = s.discord_refresh.replace(['\r', '\n'], " ");
    let text = format!(
                "hide_in_games={}\nautostart={}\nhide_for_apps={}\napps={}\nshape={}\nskin={}\ntheme={}\ncolor={}\naccent={:06X}\nopacity={}\nisland_blur={}\nwindow_opacity={}\nwindow_blur={}\nclock={}\nclock_seconds={}\ntime_format={}\nbattery={}\nhide_idle_dots={}\nhidden_tabs={}\ndock_enabled={}\ndock={}\nopen_delay={}\nclose_delay={}\neq_gain={}\nui_scale={}\nwidth={}\nweather_city={}\nupdate_repo={}\ndiscord_client_id={}\ndiscord_token={}\ndiscord_refresh={}\ndiscord_expires={}\nai_base={}\nai_key={}\nai_model={}\nai_mode={}\nai_system={}\nai_workspace={}\nai_agent={}\nai_confirm={}\nnickname={}\nwelcome_seen={}\nchat_panel_h={}\nnewyear_snow={}\nnewyear_garland={}\nquick_launcher={}\nquick_hotkey={}\n",
        if s.hide_in_games { 1 } else { 0 },
        if s.autostart { 1 } else { 0 },
        if s.hide_for_apps { 1 } else { 0 },
        apps,
        shape,
        skin,
        theme,
        color,
        s.accent_color & 0xFFFFFF,
        s.opacity.clamp(40, 100),
        if s.island_blur { 1 } else { 0 },
        s.window_opacity.clamp(55, 100),
        if s.window_blur { 1 } else { 0 },
        if s.clock_in_island { 1 } else { 0 },
        if s.clock_seconds { 1 } else { 0 },
        time_format,
        if s.battery_in_island { 1 } else { 0 },
        if s.hide_idle_dots { 1 } else { 0 },
        s.hidden_tabs & 0x1FF,
        if s.dock_enabled { 1 } else { 0 },
        s.dock.join("|"),
        s.open_delay_ms,
        s.close_delay_ms,
        s.eq_gain,
        s.ui_scale.clamp(80, 200),
        s.width.clamp(100, 160),
        weather_city,
        update_repo,
        discord_client_id,
        discord_token,
        discord_refresh,
        s.discord_expires,
        ai_base,
        ai_key,
        ai_model,
        ai_mode,
        ai_system,
        ai_workspace,
        if s.ai_agent { 1 } else { 0 },
        if s.ai_confirm { 1 } else { 0 },
        nickname,
        if s.welcome_seen { 1 } else { 0 },
        s.chat_panel_h,
        if s.new_year_snow { 1 } else { 0 },
        if s.new_year_garland { 1 } else { 0 },
        if s.quick_launcher { 1 } else { 0 },
        s.quick_hotkey.replace(['\r', '\n'], " ")
    );
    let _ = std::fs::write(path, text);
}

pub fn autostart_enabled() -> bool {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    hkcu.open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Run")
        .and_then(|k| k.get_value::<String, _>("MellowBar"))
        .is_ok()
}

pub fn set_autostart(enabled: bool) {
    use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};
    use winreg::RegKey;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    if let Ok(key) = hkcu.open_subkey_with_flags("Software\\Microsoft\\Windows\\CurrentVersion\\Run", KEY_SET_VALUE) {
        if enabled {
            if let Ok(exe) = std::env::current_exe() {
                let _ = key.set_value("MellowBar", &format!("\"{}\"", exe.display()));
            }
        } else {
            let _ = key.delete_value("MellowBar");
        }
    }
}

/// Since Windows 11 26H2 the ConsentStore registry is no longer updated while
/// an app is capturing, so the microphone is detected from active Core Audio
/// capture sessions and the registry is only a fallback for older builds.
pub fn microphone_in_use() -> bool {
    microphone_status().0
}

/// True when the microphone is capturing, plus the executable that owns the
/// active capture session (if it can be resolved).
pub fn microphone_status() -> (bool, Option<String>) {
    match mic_session_pid() {
        Some(pid) => {
            let app = pid.and_then(process_name).map(|name| friendly_name(&name));
            (pid.is_some(), app)
        }
        None => (consent_active("microphone"), None),
    }
}

fn friendly_name(process: &str) -> String {
    let base = process.strip_suffix(".exe").unwrap_or(process);
    let mut chars = base.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// Kept for the diagnostic probe.  The live app uses `microphone_in_use` and
/// `CameraMonitor`, because the registry is frozen on current Windows builds.
pub fn privacy_status() -> (bool, bool) {
    (microphone_in_use(), consent_active("webcam"))
}

fn mic_session_pid() -> Option<Option<u32>> {
    use windows::core::Interface;
    use windows::Win32::Media::Audio::{
        eCapture, AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2,
        IMMDeviceEnumerator, DEVICE_STATE_ACTIVE, MMDeviceEnumerator,
    };
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let devices = enumerator
            .EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)
            .ok()?;
        let count = devices.GetCount().ok()?;
        for i in 0..count {
            let Ok(device) = devices.Item(i) else { continue };
            let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
                continue;
            };
            let Ok(sessions) = manager.GetSessionEnumerator() else {
                continue;
            };
            let n = sessions.GetCount().unwrap_or(0);
            for j in 0..n {
                let Ok(session) = sessions.GetSession(j) else { continue };
                let active = session
                    .GetState()
                    .map(|state| state == AudioSessionStateActive)
                    .unwrap_or(false);
                if !active {
                    continue;
                }
                if let Ok(control) = session.cast::<IAudioSessionControl2>() {
                    // system notification sounds are not a real microphone user
                    if control.IsSystemSoundsSession().0 == 0 {
                        continue;
                    }
                    let pid = control.GetProcessId().unwrap_or(0);
                    if pid > 4 {
                        // Our own diagnostic/audio helpers are not the app the
                        // user is interested in.
                        if process_name(pid).as_deref() != Some("mellowbar.exe") {
                            return Some(Some(pid));
                        }
                    }
                }
            }
        }
        Some(None)
    }
}

/// Watches the camera stack through Media Foundation's sensor activity report,
/// the same signal Windows uses for its camera privacy indicator.  On Windows 11
/// 26H2 the ConsentStore registry is frozen and the FrameServer service is not
/// reliably started, so this is the dependable way to know a camera is live.
pub struct CameraMonitor {
    in_use: Arc<AtomicBool>,
}

#[windows::core::implement(IMFSensorActivitiesReportCallback)]
struct CameraCallback {
    in_use: Arc<AtomicBool>,
}

impl IMFSensorActivitiesReportCallback_Impl for CameraCallback_Impl {
    fn OnActivitiesReport(
        &self,
        report: Option<&IMFSensorActivitiesReport>,
    ) -> windows::core::Result<()> {
        let mut streaming = false;
        if let Some(report) = report {
            unsafe {
                let devices = report.GetCount().unwrap_or(0);
                for i in 0..devices {
                    let Ok(device) = report.GetActivityReport(i) else {
                        continue;
                    };
                    let processes = device.GetProcessCount().unwrap_or(0);
                    for j in 0..processes {
                        let Ok(activity) = device.GetProcessActivity(j) else {
                            continue;
                        };
                        if activity
                            .GetStreamingState()
                            .map(|state| state.as_bool())
                            .unwrap_or(false)
                        {
                            streaming = true;
                        }
                    }
                }
            }
        }
        self.in_use.store(streaming, Ordering::Relaxed);
        Ok(())
    }
}

impl CameraMonitor {
    pub fn new() -> Self {
        let in_use = Arc::new(AtomicBool::new(false));
        let flag = in_use.clone();
        std::thread::spawn(move || unsafe {
            use windows::Win32::Media::MediaFoundation::{
                MFCreateSensorActivityMonitor, MFStartup, MFSTARTUP_FULL, MF_VERSION,
            };
            use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL);
            let callback: IMFSensorActivitiesReportCallback =
                CameraCallback { in_use: flag }.into();
            match MFCreateSensorActivityMonitor(&callback) {
                Ok(monitor) => {
                    let _ = monitor.Start();
                    crate::render::log("camera activity monitor started");
                    loop {
                        std::thread::park();
                    }
                }
                Err(err) => {
                    crate::render::log(&format!("camera activity monitor failed: {:?}", err));
                }
            }
        });
        Self { in_use }
    }

    pub fn in_use(&self) -> bool {
        self.in_use.load(Ordering::Relaxed)
    }
}

pub fn consent_active(kind: &str) -> bool {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let path = format!(
        "Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\{}",
        kind
    );
    let key = match hkcu.open_subkey(&path) {
        Ok(k) => k,
        Err(_) => return false,
    };
    if scan_consent(&key) {
        return true;
    }
    if let Ok(np) = key.open_subkey("NonPackaged") {
        if scan_consent(&np) {
            return true;
        }
    }
    false
}

fn scan_consent(key: &winreg::RegKey) -> bool {
    for name in key.enum_keys().flatten() {
        if let Ok(sub) = key.open_subkey(&name) {
            let start: u64 = sub.get_value("LastUsedTimeStart").unwrap_or(0);
            let stop: u64 = sub.get_value("LastUsedTimeStop").unwrap_or(0);
            if start != 0 && stop == 0 {
                return true;
            }
        }
    }
    false
}

/// Reads the peak level of the default audio output so the equalizer can
/// react to real sound instead of a fixed animation.
pub struct PeakMeter {
    meter: Option<windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation>,
}

impl PeakMeter {
    pub fn new() -> Self {
        let mut meter = Self { meter: None };
        meter.refresh();
        meter
    }

    pub fn refresh(&mut self) {
        use windows::Win32::Media::Audio::{
            eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator,
        };
        use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
        use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
        unsafe {
            let Ok(enumerator) =
                CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
            else {
                return;
            };
            let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) else {
                return;
            };
            let Ok(meter) = device.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None) else {
                return;
            };
            self.meter = Some(meter);
        }
    }

    pub fn peak(&mut self) -> f32 {
        if let Some(meter) = &self.meter {
            if let Ok(value) = unsafe { meter.GetPeakValue() } {
                return value.clamp(0.0, 1.0);
            }
        }
        self.refresh();
        0.0
    }
}

/// One application that currently has an audio session on the default output.
#[derive(Clone, Debug)]
pub struct AudioApp {
    pub pid: u32,
    pub name: String,
    pub volume: f32,
}

fn render_session_manager() -> Option<windows::Win32::Media::Audio::IAudioSessionManager2> {
    use windows::Win32::Media::Audio::{
        eConsole, eRender, IAudioSessionManager2, IMMDeviceEnumerator, MMDeviceEnumerator,
    };
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
    unsafe {
        let enumerator =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .ok()?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None).ok()
    }
}

/// Active audio sessions grouped by process, loudest first. Used by the app
/// volume mixer on the music page.
pub fn audio_sessions() -> Vec<AudioApp> {
    use windows::core::Interface;
    use windows::Win32::Media::Audio::{
        AudioSessionStateActive, IAudioSessionControl2, ISimpleAudioVolume,
    };

    let Some(manager) = render_session_manager() else {
        return Vec::new();
    };
    let mut out: Vec<AudioApp> = Vec::new();
    unsafe {
        let Ok(list) = manager.GetSessionEnumerator() else {
            return out;
        };
        let count = list.GetCount().unwrap_or(0);
        for i in 0..count {
            let Ok(control) = list.GetSession(i) else {
                continue;
            };
            let Ok(control2) = control.cast::<IAudioSessionControl2>() else {
                continue;
            };
            if control2.GetState().ok() != Some(AudioSessionStateActive) {
                continue;
            }
            let pid = control2.GetProcessId().unwrap_or(0);
            if pid == 0 || pid == std::process::id() || out.iter().any(|a| a.pid == pid) {
                continue;
            }
            let Ok(volume) = control.cast::<ISimpleAudioVolume>() else {
                continue;
            };
            let level = volume.GetMasterVolume().unwrap_or(1.0);
            let muted = volume.GetMute().map(|m| m.as_bool()).unwrap_or(false);
            out.push(AudioApp {
                pid,
                name: process_name(pid).unwrap_or_else(|| format!("pid {pid}")),
                volume: if muted { 0.0 } else { level.clamp(0.0, 1.0) },
            });
        }
    }
    // Keep the rows stable between refreshes; reordering mid-drag would make
    // the mixer feel broken.
    out.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.pid.cmp(&b.pid)));
    out
}

/// Sets one app's session volume and unmutes it.
pub fn set_app_volume(pid: u32, level: f32) {
    use windows::core::Interface;
    use windows::Win32::Media::Audio::{IAudioSessionControl2, ISimpleAudioVolume};
    let Some(manager) = render_session_manager() else {
        return;
    };
    let level = level.clamp(0.0, 1.0);
    unsafe {
        let Ok(list) = manager.GetSessionEnumerator() else {
            return;
        };
        let count = list.GetCount().unwrap_or(0);
        for i in 0..count {
            let Ok(control) = list.GetSession(i) else {
                continue;
            };
            let Ok(control2) = control.cast::<IAudioSessionControl2>() else {
                continue;
            };
            if control2.GetProcessId().ok() != Some(pid) {
                continue;
            }
            if let Ok(volume) = control.cast::<ISimpleAudioVolume>() {
                let _ = volume.SetMasterVolume(level, std::ptr::null());
                let _ = volume.SetMute(false, std::ptr::null());
            }
            break;
        }
    }
}

/// Master volume of the default output (headphones/speakers).
pub fn master_volume() -> Option<f32> {
    use windows::Win32::Media::Audio::{
        eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator,
    };
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
    unsafe {
        let enumerator =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .ok()?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        let volume = device
            .Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
            .ok()?;
        volume
            .GetMasterVolumeLevelScalar()
            .ok()
            .map(|v| v.clamp(0.0, 1.0))
    }
}

pub fn set_master_volume(level: f32) {
    use windows::Win32::Media::Audio::{
        eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator,
    };
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
    unsafe {
        let Ok(enumerator) =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            return;
        };
        let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) else {
            return;
        };
        let Ok(volume) = device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) else {
            return;
        };
        let _ = volume.SetMasterVolumeLevelScalar(level.clamp(0.0, 1.0), std::ptr::null());
        let _ = volume.SetMute(false, std::ptr::null());
    }
}

/// Diagnostic helper: opens the default microphone through WASAPI for a few
/// seconds so the session detection can be verified.
pub fn mic_hold(seconds: u64) {
    use windows::Win32::Media::Audio::{
        eCapture, eConsole, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator,
        MMDeviceEnumerator, AUDCLNT_SHAREMODE_SHARED,
    };
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL};
    unsafe {
        let Ok(enumerator) =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            crate::render::log("hold: no enumerator");
            return;
        };
        let Ok(device) = enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) else {
            crate::render::log("hold: no device");
            return;
        };
        let Ok(client) = device.Activate::<IAudioClient>(CLSCTX_ALL, None) else {
            crate::render::log("hold: no client");
            return;
        };
        let Ok(format) = client.GetMixFormat() else {
            crate::render::log("hold: no mix format");
            return;
        };
        let initialized =
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 10_000_000, 0, format, None);
        CoTaskMemFree(Some(format as *const c_void));
        if let Err(err) = initialized {
            crate::render::log(&format!("hold: init failed {:?}", err));
            return;
        }
        if let Err(err) = client.GetService::<IAudioCaptureClient>() {
            crate::render::log(&format!("hold: service failed {:?}", err));
            return;
        }
        if let Err(err) = client.Start() {
            crate::render::log(&format!("hold: start failed {:?}", err));
            return;
        }
        crate::render::log("hold: started");
        std::thread::sleep(std::time::Duration::from_secs(seconds));
        let _ = client.Stop();
        crate::render::log("hold: stopped");
    }
}

/// Diagnostic helper: streams the first camera through Media Foundation (the
/// same path apps like Teams use) for a few seconds so camera detection can be
/// verified.
pub fn cam_hold(seconds: u64) {
    use windows::Win32::Media::MediaFoundation::{
        MFCreateAttributes, MFCreateSourceReaderFromMediaSource, MFEnumDeviceSources, MFStartup,
        MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        MF_SOURCE_READER_FIRST_VIDEO_STREAM, MFSTARTUP_FULL, MF_VERSION,
    };
    use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};

    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if MFStartup(MF_VERSION, MFSTARTUP_FULL).is_err() {
            crate::render::log("cam-hold: mfstartup failed");
            return;
        }
        let mut attrs = None;
        if MFCreateAttributes(&mut attrs, 2).is_err() {
            crate::render::log("cam-hold: attributes failed");
            return;
        }
        let Some(attrs) = attrs else { return };
        let _ = attrs.SetGUID(
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        );
        let mut activates: *mut Option<windows::Win32::Media::MediaFoundation::IMFActivate> =
            null_mut();
        let mut count = 0u32;
        if MFEnumDeviceSources(&attrs, &mut activates, &mut count).is_err() || count == 0 {
            crate::render::log("cam-hold: no devices");
            return;
        }
        let list = std::slice::from_raw_parts(activates, count as usize);
        let Some(activate) = &list[0] else {
            crate::render::log("cam-hold: empty device");
            return;
        };
        let source: windows::Win32::Media::MediaFoundation::IMFMediaSource =
            match activate.ActivateObject() {
            Ok(source) => source,
            Err(err) => {
                crate::render::log(&format!("cam-hold: activate failed {:?}", err));
                return;
            }
        };
        let reader = match MFCreateSourceReaderFromMediaSource(&source, None) {
            Ok(reader) => reader,
            Err(err) => {
                crate::render::log(&format!("cam-hold: reader failed {:?}", err));
                return;
            }
        };
        let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        match reader.GetNativeMediaType(stream, 0) {
            Ok(native) => {
                if let Err(err) = reader.SetCurrentMediaType(stream, None, &native) {
                    crate::render::log(&format!("cam-hold: set type failed {:?}", err));
                }
            }
            Err(err) => crate::render::log(&format!("cam-hold: native type failed {:?}", err)),
        }
        crate::render::log("cam-hold: streaming");
        let start = Instant::now();
        let mut reads = 0u32;
        while start.elapsed().as_secs() < seconds {
            let mut actual = 0u32;
            let mut flags = 0u32;
            let mut timestamp = 0i64;
            let mut sample = None;
            if let Err(err) = reader.ReadSample(
                stream,
                0,
                Some(&mut actual),
                Some(&mut flags),
                Some(&mut timestamp),
                Some(&mut sample),
            ) {
                crate::render::log(&format!("cam-hold: read failed {:?}", err));
                break;
            }
            reads += 1;
            std::thread::sleep(std::time::Duration::from_millis(40));
        }
        CoTaskMemFree(Some(activates as *const c_void));
        crate::render::log(&format!("cam-hold: stopped after {} reads", reads));
    }
}

pub fn mic_debug() -> String {    use windows::core::Interface;
    use windows::Win32::Media::Audio::{
        eCapture, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator,
        DEVICE_STATE_ACTIVE, MMDeviceEnumerator,
    };
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
    unsafe {
        let enumerator = match CoCreateInstance::<_, IMMDeviceEnumerator>(
            &MMDeviceEnumerator,
            None,
            CLSCTX_ALL,
        ) {
            Ok(value) => value,
            Err(err) => return format!("no-enumerator {:?}", err),
        };
        let devices = match enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) {
            Ok(value) => value,
            Err(err) => return format!("no-endpoints {:?}", err),
        };
        let count = devices.GetCount().unwrap_or(0);
        let mut out = format!("devices={}", count);
        for i in 0..count {
            let device = match devices.Item(i) {
                Ok(value) => value,
                Err(err) => {
                    out.push_str(&format!(" dev{}:err {:?}", i, err));
                    continue;
                }
            };
            let manager = match device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) {
                Ok(value) => value,
                Err(err) => {
                    out.push_str(&format!(" dev{}:activate {:?}", i, err));
                    continue;
                }
            };
            let sessions = match manager.GetSessionEnumerator() {
                Ok(value) => value,
                Err(err) => {
                    out.push_str(&format!(" dev{}:sessions {:?}", i, err));
                    continue;
                }
            };
            let n = sessions.GetCount().unwrap_or(0);
            out.push_str(&format!(" dev{}=[{}]", i, n));
            for j in 0..n {
                if let Ok(session) = sessions.GetSession(j) {
                    let state = session.GetState().map(|v| v.0).unwrap_or(-1);
                    let mut info = String::new();
                    if let Ok(control) = session.cast::<IAudioSessionControl2>() {
                        let sounds = control.IsSystemSoundsSession();
                        let pid = control.GetProcessId().unwrap_or(0);
                        info = format!(",ss={},pid={}", sounds.0, pid);
                    }
                    out.push_str(&format!(" s{}:{}{}", j, state, info));
                }
            }
        }
        out
    }
}

#[derive(Clone, Copy, Default)]
pub struct Metrics {
    pub cpu: f32,
    pub gpu: f32,
    pub ram: f32,
    pub down: f64,
    pub up: f64,
}

/// GPU utilization from the Windows performance counters. A wildcard query is
/// opened once; each sample keeps the busiest 3D engine, which tracks the
/// overall load closely without adding up every process twice.
pub struct GpuSampler {
    query: isize,
    counter: isize,
    ready: bool,
    pub load: f32,
}

impl GpuSampler {
    pub fn new() -> Self {
        let mut sampler = Self {
            query: 0,
            counter: 0,
            ready: false,
            load: 0.0,
        };
        unsafe {
            let mut query = 0isize;
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
                return sampler;
            }
            let path: Vec<u16> = "\\GPU Engine(*)\\Utilization Percentage\0"
                .encode_utf16()
                .collect();
            let mut counter = 0isize;
            if PdhAddEnglishCounterW(query, PCWSTR(path.as_ptr()), 0, &mut counter) != 0 {
                let _ = PdhCloseQuery(query);
                return sampler;
            }
            // Prime the query once; the first formatted value is often invalid.
            let _ = PdhCollectQueryData(query);
            sampler.query = query;
            sampler.counter = counter;
            sampler.ready = true;
        }
        sampler
    }

    pub fn sample(&mut self) {
        if !self.ready {
            return;
        }
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return;
            }
            let mut size = 0u32;
            let mut count = 0u32;
            let status = PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut size,
                &mut count,
                None,
            );
            if status != PDH_MORE_DATA || size == 0 || count == 0 {
                self.load = 0.0;
                return;
            }
            let mut buf = vec![0u8; size as usize];
            let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut size,
                &mut count,
                Some(items),
            ) != 0
            {
                return;
            }
            let rows = std::slice::from_raw_parts(items, count as usize);
            let mut busiest = 0.0f64;
            for row in rows {
                let name = row.szName.to_string().unwrap_or_default();
                if !name.to_ascii_lowercase().contains("engtype_3d") {
                    continue;
                }
                if row.FmtValue.CStatus > 1 {
                    continue;
                }
                let value = row.FmtValue.Anonymous.doubleValue;
                if value.is_finite() {
                    busiest = busiest.max(value.clamp(0.0, 100.0));
                }
            }
            self.load = busiest as f32;
        }
    }
}

pub struct MetricsSampler {
    last: Option<(u64, u64, u64, Instant)>,
    net: Option<(u64, u64, Instant)>,
    gpu: GpuSampler,
    pub current: Metrics,
}

impl MetricsSampler {
    pub fn new() -> Self {
        Self {
            last: None,
            net: None,
            gpu: GpuSampler::new(),
            current: Metrics::default(),
        }
    }

    pub fn sample(&mut self) {
        self.gpu.sample();
        self.current.gpu = self.gpu.load;
        unsafe {
            // CPU
            let mut idle = FILETIME::default();
            let mut kernel = FILETIME::default();
            let mut user = FILETIME::default();
            if GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).is_ok() {
                let idle_t = ft(idle);
                let total_t = ft(kernel) + ft(user);
                if let Some((li, lt, _lu, at)) = self.last {
                    let dt = at.elapsed().as_secs_f64().max(0.001);
                    let di = idle_t.saturating_sub(li);
                    let dtotal = total_t.saturating_sub(lt);
                    if dtotal > 0 {
                        let busy = dtotal.saturating_sub(di) as f64 / dtotal as f64;
                        let target = (busy * 100.0) as f32;
                        self.current.cpu = self.current.cpu * 0.6 + target * 0.4;
                    }
                    let _ = dt;
                    self.last = Some((idle_t, total_t, ft(user), Instant::now()));
                } else {
                    self.last = Some((idle_t, total_t, ft(user), Instant::now()));
                }
            }

            // RAM
            let mut mem = MEMORYSTATUSEX {
                dwLength: size_of::<MEMORYSTATUSEX>() as u32,
                ..zeroed()
            };
            if GlobalMemoryStatusEx(&mut mem).is_ok() {
                self.current.ram = mem.dwMemoryLoad as f32;
            }

            // Network
            let mut table: *mut MIB_IF_TABLE2 = null_mut();
            if GetIfTable2(&mut table).0 == 0 && !table.is_null() {
                let n = (*table).NumEntries as usize;
                let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), n);
                let mut rx = 0u64;
                let mut tx = 0u64;
                for row in rows {
                    let kind = row.Type;
                    if kind == 24 {
                        continue;
                    }
                    if row.OperStatus.0 != 1 {
                        continue;
                    }
                    rx += row.InOctets;
                    tx += row.OutOctets;
                }
                FreeMibTable(table as *const c_void);
                let now = Instant::now();
                if let Some((prx, ptx, at)) = self.net {
                    let dt = now.duration_since(at).as_secs_f64().max(0.001);
                    let d_rx = rx.saturating_sub(prx) as f64 / dt;
                    let d_tx = tx.saturating_sub(ptx) as f64 / dt;
                    self.current.down = self.current.down * 0.35 + d_rx * 0.65;
                    self.current.up = self.current.up * 0.35 + d_tx * 0.65;
                }
                self.net = Some((rx, tx, now));
            }
        }
    }
}

fn ft(t: FILETIME) -> u64 {
    ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64
}

fn process_path(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let result = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(handle);
        result.ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

fn process_name(pid: u32) -> Option<String> {
    process_path(pid)?
        .rsplit(['\\', '/'])
        .next()
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
}

/// Voice-chat and call apps that must never drive the island's equalizer or
/// the collapsed "now playing" card, even if they publish a media session or
/// make the output meter move.
pub fn is_voice_app(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    const BLOCKED: &[&str] = &[
        "discord",
        "teamspeak",
        "ts3client",
        "ts3",
        "mumble",
        "skype",
        "zoom",
        "slack",
        "whatsapp",
        "viber",
        "signal",
        "webex",
        "teams",
        "zulip",
        "element",
    ];
    BLOCKED.iter().any(|b| n.contains(b))
}

/// Loudest audio session that is not a voice-chat app. Discord/TeamSpeak voice
/// still goes to the mixer, but this value only feeds the music equalizer.
pub fn non_voice_peak() -> Option<f32> {
    use windows::core::Interface;
    use windows::Win32::Media::Audio::{
        AudioSessionStateActive, IAudioSessionControl2,
    };
    use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;

    let manager = render_session_manager()?;
    let mut best = 0.0f32;
    let mut any = false;
    unsafe {
        let Ok(list) = manager.GetSessionEnumerator() else {
            return None;
        };
        let count = list.GetCount().unwrap_or(0);
        for i in 0..count {
            let Ok(control) = list.GetSession(i) else {
                continue;
            };
            let Ok(control2) = control.cast::<IAudioSessionControl2>() else {
                continue;
            };
            if control2.GetState().ok() != Some(AudioSessionStateActive) {
                continue;
            }
            let pid = control2.GetProcessId().unwrap_or(0);
            if pid == 0 || pid == std::process::id() {
                continue;
            }
            if process_name(pid)
                .map(|name| is_voice_app(&name))
                .unwrap_or(false)
            {
                continue;
            }
            let Ok(meter) = control.cast::<IAudioMeterInformation>() else {
                continue;
            };
            if let Ok(peak) = meter.GetPeakValue() {
                any = true;
                best = best.max(peak);
            }
        }
    }
    if any {
        Some(best)
    } else {
        None
    }
}

/// Icon of an app's executable, for the mixer columns. The caller owns the
/// returned HICON and must destroy it (the renderer does that after converting
/// it to a D2D bitmap).
pub fn process_icon(pid: u32) -> Option<windows::Win32::UI::WindowsAndMessaging::HICON> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::UI::Shell::ExtractIconW;
    let path = process_path(pid)?;
    let wide = HSTRING::from(path);
    unsafe {
        let icon = ExtractIconW(None, PCWSTR(wide.as_ptr()), 0);
        if icon.0.is_null() || icon.0 as isize == 1 {
            None
        } else {
            Some(icon)
        }
    }
}

/// Bring Discord's main window forward. The OAuth consent dialog is drawn
/// inside the Discord window, so it is invisible while a fullscreen game owns
/// the foreground. Layered windows cannot take focus by themselves, so join
/// the foreground thread's input queue for the duration of the call.
pub fn focus_discord() {
    unsafe {
        FOUND_DISCORD.store(0, Ordering::Relaxed);
        let _ = EnumWindows(Some(discord_window_cb), LPARAM(0));
        let raw = FOUND_DISCORD.load(Ordering::Relaxed);
        if raw == 0 {
            return;
        }
        let hwnd = HWND(raw as *mut _);
        let _ = ShowWindow(hwnd, SW_RESTORE);
        let fg = GetForegroundWindow();
        let fg_thread = if fg.0.is_null() { 0 } else { GetWindowThreadProcessId(fg, None) };
        let my_thread = GetCurrentThreadId();
        let joined = fg_thread != 0 && fg_thread != my_thread;
        if joined {
            let _ = AttachThreadInput(fg_thread, my_thread, true);
        }
        let _ = SetForegroundWindow(hwnd);
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        let _ = SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        if joined {
            let _ = AttachThreadInput(fg_thread, my_thread, false);
        }
    }
}

static FOUND_DISCORD: AtomicIsize = AtomicIsize::new(0);

unsafe extern "system" fn discord_window_cb(hwnd: HWND, _lparam: LPARAM) -> BOOL {
    if !IsWindowVisible(hwnd).as_bool() {
        return BOOL(1);
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == 0 || process_name(pid).as_deref() != Some("discord.exe") {
        return BOOL(1);
    }
    let mut class = [0u16; 128];
    let n = GetClassNameW(hwnd, &mut class);
    if n == 0 || String::from_utf16_lossy(&class[..n as usize]) != "Chrome_WidgetWin_1" {
        return BOOL(1);
    }
    let mut rect = RECT::default();
    if GetWindowRect(hwnd, &mut rect).is_err() {
        return BOOL(1);
    }
    if rect.right - rect.left < 800 || rect.bottom - rect.top < 500 {
        return BOOL(1);
    }
    FOUND_DISCORD.store(hwnd.0 as isize, Ordering::Relaxed);
    BOOL(0)
}

/// PID of the app that should be captured when the island starts a screen
/// share. Discord's `TOGGLE_SCREENSHARE` streams a `pid` directly instead of
/// opening the window/screen picker, so hand it the app that owns the
/// foreground. Shell windows, Discord itself and our own process are skipped so
/// the picker still appears when there is nothing sensible to capture.
pub fn foreground_stream_pid() -> Option<u32> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == std::process::id() {
            return None;
        }
        match process_name(pid).as_deref() {
            Some("discord.exe")
            | Some("explorer.exe")
            | Some("searchhost.exe")
            | Some("startmenuexperiencehost.exe")
            | Some("shellexperiencehost.exe")
            | Some("textinputhost.exe")
            | Some("mellowbar.exe") => None,
            Some(_) => Some(pid),
            None => None,
        }
    }
}

/// Executable name (lower-case) of the process that owns the foreground window.
pub fn foreground_process_name() -> Option<String> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        process_name(pid)
    }
}

/// Two-letter code of the keyboard layout used by the foreground window.
pub fn keyboard_layout_code() -> Option<String> {
    unsafe {
        let hwnd = GetForegroundWindow();
        let tid = if hwnd.0.is_null() {
            0
        } else {
            GetWindowThreadProcessId(hwnd, None)
        };
        let hkl = GetKeyboardLayout(tid);
        let langid = (hkl.0 as u32) & 0xFFFF;
        if langid == 0 {
            return None;
        }
        Some(layout_label(langid))
    }
}

fn layout_label(langid: u32) -> String {
    let primary = langid & 0x3FF;
    let code = match primary {
        0x01 => "AR",
        0x02 => "BG",
        0x03 => "CA",
        0x04 => "ZH",
        0x05 => "CS",
        0x06 => "DA",
        0x07 => "DE",
        0x08 => "EL",
        0x09 => "EN",
        0x0A => "ES",
        0x0B => "FI",
        0x0C => "FR",
        0x0D => "HE",
        0x0E => "HU",
        0x0F => "IS",
        0x10 => "IT",
        0x11 => "JA",
        0x12 => "KO",
        0x13 => "NL",
        0x14 => "NO",
        0x15 => "PL",
        0x16 => "PT",
        0x18 => "RO",
        0x19 => "RU",
        0x1A => "HR",
        0x1B => "SK",
        0x1C => "SQ",
        0x1D => "SV",
        0x1E => "TH",
        0x1F => "TR",
        0x20 => "UR",
        0x21 => "ID",
        0x22 => "UK",
        0x23 => "BE",
        0x24 => "SL",
        0x25 => "ET",
        0x26 => "LV",
        0x27 => "LT",
        0x28 => "MK",
        0x29 => "MT",
        0x2A => "FA",
        0x2B => "HY",
        0x2C => "AZ",
        0x2D => "EU",
        0x2E => "MK",
        0x2F => "KK",
        0x37 => "KA",
        0x39 => "HI",
        0x3A => "MS",
        0x3E => "MS",
        0x41 => "AF",
        0x42 => "KA",
        0x43 => "FO",
        0x44 => "UZ",
        0x45 => "BN",
        0x46 => "MN",
        0x47 => "GU",
        0x49 => "TA",
        0x4A => "TE",
        0x4B => "KN",
        0x4C => "ML",
        0x4D => "AS",
        0x4E => "MR",
        0x4F => "SA",
        0x50 => "MN",
        0x51 => "BO",
        0x53 => "LO",
        0x54 => "SI",
        0x56 => "MY",
        0x57 => "KM",
        0x5E => "AM",
        _ => return format!("{:02X}", langid & 0xFF),
    };
    code.to_string()
}

/// A tiny background watcher for an active VPN/tunnel adapter. It resolves the
/// exit country through a public geo-IP endpoint and exposes the two-letter
/// code for the collapsed badge. All network work happens off the UI thread.
pub struct VpnMonitor {
    country: Arc<Mutex<Option<String>>>,
    active: Arc<AtomicBool>,
}

impl VpnMonitor {
    pub fn new() -> Self {
        let country = Arc::new(Mutex::new(None));
        let active = Arc::new(AtomicBool::new(false));
        let shared = country.clone();
        let live = active.clone();
        std::thread::spawn(move || {
            let mut last: Option<String> = None;
            let mut last_lookup: Option<std::time::Instant> = None;
            loop {
                let up = vpn_interface_up();
                live.store(up, Ordering::Relaxed);
                let mut next = last.clone();
                if up {
                    // The adapter state is polled every few seconds, but the
                    // public geo-IP lookup only runs when the code is stale or
                    // missing (and retries slowly while the network is down).
                    let stale = last_lookup
                        .map(|at| at.elapsed() >= std::time::Duration::from_secs(600))
                        .unwrap_or(true);
                    let missing = next.is_none();
                    let retry = last_lookup
                        .map(|at| at.elapsed() >= std::time::Duration::from_secs(30))
                        .unwrap_or(true);
                    if stale || (missing && retry) {
                        last_lookup = Some(std::time::Instant::now());
                        if let Ok(text) = crate::ai::get_text("https://ipinfo.io/country") {
                            if let Some(code) = parse_country(&text) {
                                next = Some(code);
                            }
                        }
                    }
                } else {
                    next = None;
                    last_lookup = None;
                }
                if next != last {
                    last = next.clone();
                    if let Ok(mut slot) = shared.lock() {
                        *slot = next;
                    }
                }
                std::thread::sleep(std::time::Duration::from_secs(5));
            }
        });
        Self { country, active }
    }

    pub fn country(&self) -> Option<String> {
        self.country.lock().ok().and_then(|c| c.clone())
    }

    /// True while a VPN-like adapter is connected, even if the country lookup
    /// has not succeeded yet (the badge then falls back to «VPN»).
    pub fn active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }
}

fn parse_country(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if let Some(pos) = trimmed.find("\"country\"") {
        let rest = &trimmed[pos + 9..];
        if let Some(start) = rest.find('"') {
            let rest = &rest[start + 1..];
            if let Some(end) = rest.find('"') {
                let code = &rest[..end];
                if code.len() == 2 && code.chars().all(|c| c.is_ascii_alphabetic()) {
                    return Some(code.to_ascii_uppercase());
                }
            }
        }
    }
    let code: String = trimmed
        .chars()
        .filter(|c| c.is_ascii_alphabetic())
        .take(2)
        .collect();
    if code.len() == 2 {
        Some(code.to_ascii_uppercase())
    } else {
        None
    }
}

fn vpn_interface_up() -> bool {
    const KEYWORDS: &[&str] = &[
        "vpn", "wireguard", "openvpn", "tap-windows", "tap0901", "nordlynx", "wintun",
        "tailscale", "zerotier", "proton", "mullvad", "surfshark", "expressvpn",
        "windscribe", "psiphon", "outline", "shadowsocks", "v2ray", "sing-box",
    ];
    // Built-in Windows tunnelling helpers are not VPNs.
    const NOT_VPN: &[&str] = &["teredo", "isatap", "6to4", "pseudo-interface", "loopback"];
    unsafe {
        let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        if GetIfTable2(&mut table).0 != 0 || table.is_null() {
            return false;
        }
        let n = (*table).NumEntries as usize;
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), n);
        let mut found = false;
        for row in rows {
            if row.OperStatus.0 != 1 {
                continue;
            }
            let alias_l = wide_field(&row.Alias).to_ascii_lowercase();
            let desc_l = wide_field(&row.Description).to_ascii_lowercase();
            if NOT_VPN
                .iter()
                .any(|k| desc_l.contains(k) || alias_l.contains(k))
            {
                continue;
            }
            let named = KEYWORDS
                .iter()
                .any(|k| desc_l.contains(k) || alias_l.contains(k));
            if named || row.Type == IF_TYPE_TUNNEL {
                found = true;
                break;
            }
        }
        FreeMibTable(table as *const c_void);
        found
    }
}

fn wide_field(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

/// One physical monitor whose backlight can be changed. Internal panels use the
/// DXVA2 brightness API; external displays fall back to DDC/CI VCP 0x10.
pub struct BrightnessMonitor {
    pub name: String,
    pub device: String,
    pub level: f32,
    pub supported: bool,
    phys: PHYSICAL_MONITOR,
    min: u32,
    max: u32,
    vcp: bool,
}

impl Drop for BrightnessMonitor {
    fn drop(&mut self) {
        if !self.phys.hPhysicalMonitor.0.is_null() {
            unsafe {
                let _ = DestroyPhysicalMonitors(std::slice::from_ref(&self.phys));
            }
        }
    }
}

impl BrightnessMonitor {
    /// Push the current `level` to the hardware. Kept separate so a slow DDC
    /// monitor can be throttled while the slider itself stays at 60 fps.
    pub fn apply(&mut self) {
        if !self.supported {
            return;
        }
        unsafe {
            if self.vcp {
                let _ = SetVCPFeature(
                    self.phys.hPhysicalMonitor,
                    0x10,
                    (self.level * self.max as f32).round() as u32,
                );
            } else {
                let span = self.max.saturating_sub(self.min);
                let value = self.min as f32 + self.level * span as f32;
                let _ = SetMonitorBrightness(self.phys.hPhysicalMonitor, value.round() as u32);
            }
        }
    }

    /// A fake monitor for deterministic snapshots.
    pub fn mock(name: &str, device: &str, level: f32) -> Self {
        Self {
            name: name.to_string(),
            device: device.to_string(),
            level,
            supported: true,
            phys: PHYSICAL_MONITOR::default(),
            min: 0,
            max: 100,
            vcp: false,
        }
    }
}

unsafe extern "system" fn collect_monitor(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    data: LPARAM,
) -> BOOL {
    let list = &mut *(data.0 as *mut Vec<HMONITOR>);
    list.push(hmonitor);
    BOOL(1)
}

/// Map "\\.\DISPLAY1" to the monitor model shown by Windows (e.g. "S24R350").
fn display_model_names() -> HashMap<String, String> {
    let mut map = HashMap::new();
    unsafe {
        for i in 0..16u32 {
            let mut adapter = DISPLAY_DEVICEW::default();
            adapter.cb = size_of::<DISPLAY_DEVICEW>() as u32;
            if !EnumDisplayDevicesW(PCWSTR::null(), i, &mut adapter, 0).as_bool() {
                break;
            }
            let device = wide_field(&adapter.DeviceName);
            for j in 0..4u32 {
                let mut mon = DISPLAY_DEVICEW::default();
                mon.cb = size_of::<DISPLAY_DEVICEW>() as u32;
                if !EnumDisplayDevicesW(
                    PCWSTR(adapter.DeviceName.as_ptr()),
                    j,
                    &mut mon,
                    0,
                )
                .as_bool()
                {
                    break;
                }
                let model = wide_field(&mon.DeviceString);
                if !model.is_empty() {
                    map.insert(device.to_ascii_uppercase(), model);
                    break;
                }
            }
        }
    }
    map
}

/// Every connected monitor, in the same order as the display settings.
pub fn brightness_monitors() -> Vec<BrightnessMonitor> {
    let models = display_model_names();
    let mut handles: Vec<HMONITOR> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(collect_monitor),
            LPARAM(&mut handles as *mut Vec<HMONITOR> as isize),
        );
    }
    let mut out = Vec::new();
    for hmonitor in handles {
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        let ok = unsafe {
            GetMonitorInfoW(hmonitor, &mut mi.monitorInfo as *mut MONITORINFO).as_bool()
        };
        let device = if ok {
            wide_field(&mi.szDevice)
        } else {
            String::new()
        };
        let name = models
            .get(&device.to_ascii_uppercase())
            .cloned()
            .unwrap_or_else(|| {
                let trimmed = device.replace("\\.", "").replace('\\', "");
                if trimmed.is_empty() {
                    "Монитор".to_string()
                } else {
                    trimmed
                }
            });
        let mut count = 0u32;
        let mut phys = Vec::new();
        let mut valid = unsafe {
            GetNumberOfPhysicalMonitorsFromHMONITOR(hmonitor, &mut count).is_ok() && count > 0
        };
        if valid {
            phys = vec![PHYSICAL_MONITOR::default(); count as usize];
            valid = unsafe { GetPhysicalMonitorsFromHMONITOR(hmonitor, &mut phys).is_ok() };
        }
        if !valid || phys.is_empty() {
            out.push(BrightnessMonitor {
                name,
                device,
                level: 0.0,
                supported: false,
                phys: PHYSICAL_MONITOR::default(),
                min: 0,
                max: 0,
                vcp: false,
            });
            continue;
        }
        let first = phys.remove(0);
        if !phys.is_empty() {
            unsafe {
                let _ = DestroyPhysicalMonitors(&phys);
            }
        }
        let mut min = 0u32;
        let mut cur = 0u32;
        let mut max = 0u32;
        let mut vcp = false;
        let mut supported = unsafe {
            GetMonitorBrightness(first.hPhysicalMonitor, &mut min, &mut cur, &mut max) != 0
        };
        if !supported {
            let mut vcur = 0u32;
            let mut vmax = 0u32;
            let ok = unsafe {
                GetVCPFeatureAndVCPFeatureReply(
                    first.hPhysicalMonitor,
                    0x10,
                    None,
                    &mut vcur,
                    Some(&mut vmax),
                ) != 0
            };
            if ok && vmax > 0 {
                supported = true;
                vcp = true;
                min = 0;
                cur = vcur;
                max = vmax;
            }
        }
        let level = if supported && max > min {
            (cur.saturating_sub(min) as f32 / (max - min) as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        out.push(BrightnessMonitor {
            name,
            device,
            level,
            supported,
            phys: first,
            min,
            max,
            vcp,
        });
    }
    out
}

/// Size of a dropped file plus the short date label used on its card.
pub struct FileMeta {
    pub name: String,
    pub size: u64,
    pub date: String,
}

pub fn file_meta(path: &str) -> FileMeta {
    let name = path
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(path)
        .to_string();
    let Ok(meta) = std::fs::metadata(path) else {
        return FileMeta {
            name,
            size: 0,
            date: String::new(),
        };
    };
    let date = meta
        .modified()
        .ok()
        .map(file_date_label)
        .unwrap_or_default();
    FileMeta {
        name,
        size: meta.len(),
        date,
    }
}

/// A file that just finished downloading.
#[derive(Clone, Debug)]
pub struct DownloadedFile {
    pub path: String,
    pub name: String,
    pub size: u64,
}

/// Watches the Downloads folder and reports files once their size has stopped
/// changing. Browsers either rename their temporary `.crdownload` / `.part`
/// file at the end or write straight into the final name; both end up stable
/// here. The first scan only records what is already there.
pub struct DownloadWatcher {
    dir: std::path::PathBuf,
    seen: std::collections::HashMap<std::path::PathBuf, SeenDownload>,
    primed: bool,
    next_poll: Option<Instant>,
}

struct SeenDownload {
    size: u64,
    modified: u64,
    stable_since: Instant,
    reported: bool,
}

fn downloads_dir() -> std::path::PathBuf {
    std::env::var_os("USERPROFILE")
        .map(std::path::PathBuf::from)
        .map(|home| home.join("Downloads"))
        .unwrap_or_else(|| std::path::PathBuf::from("Downloads"))
}

fn is_temp_download(path: &std::path::Path) -> bool {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "crdownload" | "part" | "partial" | "download" | "opdownload" | "tmp" | "!ut"
    )
}

impl DownloadWatcher {
    pub fn new() -> Self {
        Self {
            dir: downloads_dir(),
            seen: std::collections::HashMap::new(),
            primed: false,
            next_poll: None,
        }
    }

    /// Scan at most once a second. Returns newly finished files in the order
    /// they became stable.
    pub fn poll(&mut self, now: Instant) -> Vec<DownloadedFile> {
        if self.next_poll.map(|t| now < t).unwrap_or(false) {
            return Vec::new();
        }
        self.next_poll = Some(now + Duration::from_millis(1100));
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut present = std::collections::HashSet::new();
        let mut fresh: Vec<DownloadedFile> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = entry.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || name.eq_ignore_ascii_case("desktop.ini") {
                continue;
            }
            present.insert(path.clone());
            let size = meta.len();
            let modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let recent = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs().saturating_sub(modified) < 15 * 60)
                .unwrap_or(false);
            let temp = is_temp_download(&path);
            let entry = self.seen.entry(path.clone()).or_insert(SeenDownload {
                size,
                modified,
                stable_since: now,
                // Files already in the folder at startup must never pop up.
                reported: !self.primed || !recent,
            });
            if entry.size != size || entry.modified != modified {
                entry.size = size;
                entry.modified = modified;
                entry.stable_since = now;
            }
            if !temp
                && !entry.reported
                && recent
                && size > 0
                && now.duration_since(entry.stable_since) >= Duration::from_millis(900)
            {
                entry.reported = true;
                fresh.push(DownloadedFile {
                    path: path.to_string_lossy().to_string(),
                    name,
                    size,
                });
            }
        }
        self.seen.retain(|path, _| present.contains(path));
        self.primed = true;
        fresh
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let n = bytes as f64;
    if n < KB {
        format!("{} Б", bytes)
    } else if n < MB {
        format!("{:.0} КБ", n / KB)
    } else if n < GB {
        format!("{:.1} МБ", n / MB)
    } else {
        format!("{:.2} ГБ", n / GB)
    }
}

fn local_system_time(t: SystemTime) -> Option<SYSTEMTIME> {
    let secs = t.duration_since(UNIX_EPOCH).ok()?.as_secs();
    let ticks = (secs + 11_644_473_600).saturating_mul(10_000_000);
    let file_time = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    unsafe {
        let mut local = FILETIME::default();
        FileTimeToLocalFileTime(&file_time, &mut local).ok()?;
        let mut st = SYSTEMTIME::default();
        FileTimeToSystemTime(&local, &mut st).ok()?;
        Some(st)
    }
}

fn file_date_label(t: SystemTime) -> String {
    let Some(st) = local_system_time(t) else {
        return String::new();
    };
    let now = unsafe { GetLocalTime() };
    if st.wYear == now.wYear && st.wMonth == now.wMonth && st.wDay == now.wDay {
        format!("{:02}:{:02}", st.wHour, st.wMinute)
    } else if t
        .elapsed()
        .map(|age| age.as_secs() < 2 * 86_400)
        .unwrap_or(false)
    {
        "вчера".to_string()
    } else {
        format!("{:02}.{:02}.{}", st.wDay, st.wMonth, st.wYear)
    }
}

fn clipboard_images_dir() -> std::path::PathBuf {
    data_dir().join("clip_images")
}

/// True when the path is one of our own saved screenshots, so "Очистить" is
/// allowed to delete the file.
pub fn owns_clip_image(path: &str) -> bool {
    std::path::Path::new(path).starts_with(clipboard_images_dir())
}

pub fn delete_clip_image(path: &str) {
    if owns_clip_image(path) {
        let _ = std::fs::remove_file(path);
    }
}

/// Wrap a raw CF_DIB/CF_DIBV5 bitmap into a `.bmp` file buffer and return the
/// bytes plus the picture dimensions. Kept separate from disk IO so it can be
/// tested with a synthetic screenshot.
fn dib_to_bmp(dib: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    if dib.len() < 40 {
        return None;
    }
    let u32_at = |at: usize| -> Option<u32> {
        let mut b = [0u8; 4];
        b.copy_from_slice(dib.get(at..at + 4)?);
        Some(u32::from_le_bytes(b))
    };
    let u16_at = |at: usize| -> Option<u16> {
        let mut b = [0u8; 2];
        b.copy_from_slice(dib.get(at..at + 2)?);
        Some(u16::from_le_bytes(b))
    };
    let header_size = u32_at(0)? as usize;
    let width = u32_at(4)? as i32;
    let height = u32_at(8)? as i32;
    let planes = u16_at(12)?;
    let bits = u16_at(14)?;
    let compression = u32_at(16)?;
    let colors = u32_at(32)? as usize;
    if header_size < 40
        || header_size > dib.len()
        || width <= 0
        || height == 0
        || planes != 1
        || !matches!(bits, 1 | 4 | 8 | 16 | 24 | 32)
    {
        return None;
    }
    let palette = if bits <= 8 {
        (if colors > 0 { colors } else { 1usize << bits }) * 4
    } else {
        0
    };
    let mut pixel_at = header_size + palette;
    if compression == 3 && header_size == 40 {
        pixel_at += 12;
    }
    let mut data = dib.to_vec();
    // Screenshots arrive as 32-bit DIBs with a zero alpha channel; force it
    // opaque so WIC and pasting into other apps show the picture.
    if bits == 32 && (compression == 0 || compression == 3) {
        let mut i = pixel_at + 3;
        while i < data.len() {
            data[i] = 0xFF;
            i += 4;
        }
    }
    let off_bits = 14 + pixel_at.min(data.len());
    let file_size = 14 + data.len();
    let mut bmp = Vec::with_capacity(file_size);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&(file_size as u32).to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&(off_bits as u32).to_le_bytes());
    bmp.extend_from_slice(&data);
    Some((bmp, width as u32, height.unsigned_abs()))
}

fn save_dib_as_bmp(dib: &[u8]) -> Option<(String, u32, u32)> {
    let (bmp, width, height) = dib_to_bmp(dib)?;
    let dir = clipboard_images_dir();
    let _ = std::fs::create_dir_all(&dir);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let path = dir.join(format!("shot-{stamp}.bmp"));
    std::fs::write(&path, &bmp).ok()?;
    // Keep the screenshot folder bounded; history itself holds at most 500.
    if let Ok(entries) = std::fs::read_dir(&dir) {
        let mut files: Vec<std::path::PathBuf> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().map(|x| x == "bmp").unwrap_or(false))
            .collect();
        if files.len() > 120 {
            files.sort_by_key(|p| p.metadata().and_then(|m| m.modified()).ok());
            for old in files.drain(..files.len() - 120) {
                let _ = std::fs::remove_file(old);
            }
        }
    }
    Some((path.to_string_lossy().to_string(), width, height))
}

/// Copy a bitmap from the clipboard to `%APPDATA%\MellowBar\clip_images`.
pub fn save_clipboard_image(hwnd: HWND) -> Option<(String, u32, u32)> {
    unsafe {
        if OpenClipboard(hwnd).is_err() {
            return None;
        }
        let result = (|| {
            let handle = GetClipboardData(8)
                .or_else(|_| GetClipboardData(17))
                .ok()?;
            if handle.0.is_null() {
                return None;
            }
            let hmem = HGLOBAL(handle.0);
            let size = GlobalSize(hmem);
            if size < 40 || size > 128 * 1024 * 1024 {
                return None;
            }
            let ptr = GlobalLock(hmem) as *const u8;
            if ptr.is_null() {
                return None;
            }
            let dib = std::slice::from_raw_parts(ptr, size).to_vec();
            let _ = GlobalUnlock(hmem);
            save_dib_as_bmp(&dib)
        })();
        let _ = CloseClipboard();
        result
    }
}

/// Put one of our saved screenshots back on the clipboard as CF_DIB.
pub fn write_clipboard_image(hwnd: HWND, path: &str) -> bool {
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    if bytes.len() < 14 + 40 || &bytes[..2] != b"BM" {
        return false;
    }
    let dib = &bytes[14..];
    unsafe {
        if OpenClipboard(hwnd).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let mut ok = false;
        if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, dib.len()) {
            let ptr = GlobalLock(hmem) as *mut u8;
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(dib.as_ptr(), ptr, dib.len());
                let _ = GlobalUnlock(hmem);
                ok = SetClipboardData(8, HANDLE(hmem.0)).is_ok();
            }
        }
        let _ = CloseClipboard();
        ok
    }
}

unsafe extern "system" fn enum_windows_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let list = &mut *(lparam.0 as *mut Vec<String>);
    if !IsWindowVisible(hwnd).as_bool() || GetWindowTextLengthW(hwnd) == 0 {
        return BOOL(1);
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid != 0 {
        if let Some(name) = process_name(pid) {
            const SKIP: &[&str] = &[
                "mellowbar.exe",
                "explorer.exe",
                "applicationframehost.exe",
                "searchhost.exe",
                "startmenuexperiencehost.exe",
                "shellexperiencehost.exe",
                "textinputhost.exe",
                "lockapp.exe",
            ];
            if !SKIP.contains(&name.as_str()) && !list.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
                list.push(name);
            }
        }
    }
    BOOL(1)
}

/// Names of applications that currently have a visible top-level window.
pub fn open_window_apps() -> Vec<String> {
    let mut list: Vec<String> = Vec::new();
    unsafe {
        let ptr = &mut list as *mut Vec<String>;
        let _ = EnumWindows(Some(enum_windows_cb), LPARAM(ptr as isize));
    }
    list.sort();
    list
}

/// Light theme flag from the Windows personalisation settings.
pub fn system_uses_light_theme() -> bool {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    hkcu.open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize")
        .and_then(|k| k.get_value::<u32, _>("AppsUseLightTheme"))
        .map(|v| v != 0)
        .unwrap_or(false)
}

/// True when a fullscreen (borderless or exclusive) app owns the foreground.
pub fn foreground_fullscreen(our: HWND) -> bool {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() || hwnd == our {
            return false;
        }
        let mut cls = [0u16; 128];
        let n = GetClassNameW(hwnd, &mut cls);
        if n > 0 {
            let class = String::from_utf16_lossy(&cls[..n as usize]);
            if matches!(
                class.as_str(),
                "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Windows.UI.Core.CoreWindow"
            ) {
                return false;
            }
            if class.contains("ShellExperienceHost") {
                return false;
            }
        }
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if mon.0.is_null() {
            return false;
        }
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..zeroed()
        };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return false;
        }
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_err() {
            return false;
        }
        let m = mi.rcMonitor;
        r.left <= m.left + 1 && r.top <= m.top + 1 && r.right >= m.right - 1 && r.bottom >= m.bottom - 1
    }
}

pub fn read_clipboard_text(hwnd: HWND) -> Option<String> {
    unsafe {
        if OpenClipboard(hwnd).is_err() {
            return None;
        }
        let result = (|| {
            let handle = GetClipboardData(13 /* CF_UNICODETEXT */).ok()?;
            if handle.0.is_null() {
                return None;
            }
            let ptr = GlobalLock(HGLOBAL(handle.0)) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let mut len = 0usize;
            while *ptr.add(len) != 0 && len < 100_000 {
                len += 1;
            }
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
            let _ = GlobalUnlock(HGLOBAL(handle.0));
            Some(text)
        })();
        let _ = windows::Win32::System::DataExchange::CloseClipboard();
        result
    }
}

pub fn write_clipboard_text(hwnd: HWND, text: &str) {
    unsafe {
        if OpenClipboard(hwnd).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) {
            let ptr = GlobalLock(hmem) as *mut u16;
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
                let _ = GlobalUnlock(hmem);
                let _ = SetClipboardData(13, HANDLE(hmem.0));
            }
        }
        let _ = windows::Win32::System::DataExchange::CloseClipboard();
    }
}

/// CF_HDROP payload: a DROPFILES header followed by a double-null-terminated
/// list of wide file paths.
pub(crate) fn dropfiles_payload(paths: &[String]) -> Vec<u8> {
    let header = size_of::<DROPFILES>();
    let mut utf16: Vec<u16> = Vec::new();
    for p in paths {
        utf16.extend(p.encode_utf16());
        utf16.push(0);
    }
    utf16.push(0);

    let mut bytes = vec![0u8; header + utf16.len() * 2];
    let df = DROPFILES {
        pFiles: header as u32,
        pt: POINT { x: 0, y: 0 },
        fNC: BOOL(0),
        fWide: BOOL(1),
    };
    unsafe {
        std::ptr::write_unaligned(bytes.as_mut_ptr() as *mut DROPFILES, df);
        let dst = bytes.as_mut_ptr().add(header) as *mut u16;
        std::ptr::copy_nonoverlapping(utf16.as_ptr(), dst, utf16.len());
    }
    bytes
}

/// Put files on the clipboard so they can be pasted into Explorer or a chat.
pub fn write_clipboard_files(hwnd: HWND, paths: &[String]) -> bool {
    if paths.is_empty() {
        return false;
    }
    let payload = dropfiles_payload(paths);
    unsafe {
        if OpenClipboard(hwnd).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let mut ok = false;
        if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, payload.len()) {
            let ptr = GlobalLock(hmem) as *mut u8;
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(payload.as_ptr(), ptr, payload.len());
                let _ = GlobalUnlock(hmem);
                ok = SetClipboardData(CF_HDROP.0 as u32, HANDLE(hmem.0)).is_ok();
            }
        }
        let _ = windows::Win32::System::DataExchange::CloseClipboard();
        ok
    }
}

/// True while the primary mouse button is physically down. Used as a safety
/// net so a jelly dent cannot stay pressed if the release happened outside the
/// island and no `WM_LBUTTONUP`/leave message reached us.
pub fn left_button_down() -> bool {
    unsafe { (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0 }
}

/// Open a dropped file with its default application.
pub fn open_path(path: &str) {
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}

/// Open Explorer on the containing folder with the downloaded file selected.
/// `explorer /select,<path>` highlights the exact file; opening the parent
/// folder alone only worked when Explorer was not already showing it.
pub fn reveal_path(path: &str) {
    let _ = std::process::Command::new("explorer.exe")
        .arg("/select,")
        .arg(path)
        .spawn();
}

/// Shell icon for a file, used by the download card. The real path gives the
/// proper image/video/archive glyph; a missing file falls back to the icon
/// registered for its extension (also keeps snapshot previews working).
pub fn file_icon(path: &str) -> Option<windows::Win32::UI::WindowsAndMessaging::HICON> {
    use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;

    fn query(
        file: &str,
        flags: windows::Win32::UI::Shell::SHGFI_FLAGS,
    ) -> Option<windows::Win32::UI::WindowsAndMessaging::HICON> {
        let wide: Vec<u16> = file.encode_utf16().chain(std::iter::once(0)).collect();
        let mut info = SHFILEINFOW::default();
        let ok = unsafe {
            SHGetFileInfoW(
                PCWSTR(wide.as_ptr()),
                FILE_ATTRIBUTE_NORMAL,
                Some(&mut info),
                size_of::<SHFILEINFOW>() as u32,
                SHGFI_ICON | SHGFI_LARGEICON | flags,
            )
        };
        if ok == 0 || info.hIcon.0.is_null() {
            None
        } else {
            Some(info.hIcon)
        }
    }

    query(path, windows::Win32::UI::Shell::SHGFI_FLAGS(0)).or_else(|| {
        let ext = std::path::Path::new(path)
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy().to_ascii_lowercase()))
            .unwrap_or_else(|| ".file".to_string());
        query(&ext, SHGFI_USEFILEATTRIBUTES)
    })
}

/// Shortcut rows show the file name without extension; `Foo.lnk` is "Foo".
pub fn shortcut_label(path: &str) -> String {
    std::path::Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.to_string())
}

/// Shows the Windows file picker filtered to shortcuts and executables and
/// returns the chosen paths. The dialog is modal, so it must run on the UI
/// thread (this is where every island click already runs).
pub fn pick_shortcuts(hwnd: HWND) -> Option<Vec<String>> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, FOS_ALLOWMULTISELECT,
        FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, SIGDN_FILESYSPATH,
    };

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
        if let Ok(options) = dialog.GetOptions() {
            let _ = dialog.SetOptions(
                options | FOS_ALLOWMULTISELECT | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM,
            );
        }
        let shortcut_name = wide("Ярлыки и программы");
        let shortcut_spec = wide("*.lnk;*.exe");
        let all_name = wide("Все файлы");
        let all_spec = wide("*.*");
        let filters = [
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(shortcut_name.as_ptr()),
                pszSpec: PCWSTR(shortcut_spec.as_ptr()),
            },
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(all_name.as_ptr()),
                pszSpec: PCWSTR(all_spec.as_ptr()),
            },
        ];
        let _ = dialog.SetFileTypes(&filters);
        let title = wide("Добавить приложение на остров");
        let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));

        // A cancelled dialog is an error HRESULT, not a reason to show one.
        if dialog.Show(hwnd).is_err() {
            return None;
        }
        let results = dialog.GetResults().ok()?;
        let count = results.GetCount().unwrap_or(0);
        let mut paths = Vec::new();
        for i in 0..count {
            let Ok(item) = results.GetItemAt(i) else {
                continue;
            };
            let Ok(name) = item.GetDisplayName(SIGDN_FILESYSPATH) else {
                continue;
            };
            if let Ok(path) = name.to_string() {
                if !path.is_empty() {
                    paths.push(path);
                }
            }
            CoTaskMemFree(Some(name.0 as *const c_void));
        }
        if paths.is_empty() {
            None
        } else {
            Some(paths)
        }
    }
}

/// Let the user point at a program's `.exe` and return its process name (the
/// lower-case file name), so any application can be added to the hide list
/// even when it is not open right now.
pub fn pick_app_process(hwnd: HWND) -> Option<String> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, SIGDN_FILESYSPATH,
    };

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
        if let Ok(options) = dialog.GetOptions() {
            let _ = dialog.SetOptions(options | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM);
        }
        let programs_name = wide("Программы");
        let programs_spec = wide("*.exe");
        let all_name = wide("Все файлы");
        let all_spec = wide("*.*");
        let filters = [
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(programs_name.as_ptr()),
                pszSpec: PCWSTR(programs_spec.as_ptr()),
            },
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(all_name.as_ptr()),
                pszSpec: PCWSTR(all_spec.as_ptr()),
            },
        ];
        let _ = dialog.SetFileTypes(&filters);
        let title = wide("Выберите программу для скрытия острова");
        let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
        if dialog.Show(hwnd).is_err() {
            return None;
        }
        let item = dialog.GetResult().ok()?;
        let name = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = name.to_string().unwrap_or_default();
        CoTaskMemFree(Some(name.0 as *const c_void));
        let file = path
            .rsplit(['\\', '/'])
            .next()
            .filter(|s| !s.is_empty())?
            .to_ascii_lowercase();
        if file.ends_with(".exe") && file != "mellowbar.exe" {
            Some(file)
        } else {
            None
        }
    }
}

pub fn format_time(seconds: f64) -> String {
    let s = seconds.max(0.0).round() as i64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// Seconds from now until the next local occurrence of `h:m`. A time that has
/// already passed (or is essentially now) is treated as tomorrow's.
pub fn seconds_until_local(h: u32, m: u32) -> f64 {
    let st = unsafe { GetLocalTime() };
    let now = st.wHour as f64 * 3600.0
        + st.wMinute as f64 * 60.0
        + st.wSecond as f64
        + st.wMilliseconds as f64 / 1000.0;
    let target = h as f64 * 3600.0 + m as f64 * 60.0;
    let mut d = target - now;
    if d <= 1.0 {
        d += 86_400.0;
    }
    d
}

/// Synthesize a short two-note bell as 16-bit mono PCM. Each note is a sine
/// with a couple of harmonics and an exponential decay.
fn pcm_wav(notes: &[(f32, f32)], dur: f32, gain: f32) -> Vec<u8> {
    const SR: f32 = 44_100.0;
    let n = (SR * dur) as usize;
    let mut pcm = vec![0.0f32; n];

    for &(freq, start) in notes {
        let s0 = (start * SR) as usize;
        for i in s0..n {
            let t = (i - s0) as f32 / SR;
            let env = (-t * 6.5).exp() * (1.0 - (-t * 900.0).exp());
            let phase = t * freq * std::f32::consts::TAU;
            let wave = phase.sin() + 0.32 * (2.0 * phase).sin() + 0.12 * (3.0 * phase).sin();
            pcm[i] += wave * env * gain;
        }
    }

    // Gentle fade-out so the end never clicks.
    let fade = (SR * 0.09) as usize;
    for i in 0..fade.min(n) {
        let g = i as f32 / fade as f32;
        pcm[n - 1 - i] *= g;
    }

    let data_len = (n * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&(SR as u32).to_le_bytes());
    out.extend_from_slice(&(SR as u32 * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in pcm {
        out.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    out
}

/// Soft B5 -> E6 ding used for timers.
fn chime_wav() -> Vec<u8> {
    pcm_wav(&[(987.77, 0.0), (1318.51, 0.145)], 1.15, 0.30)
}

/// Brighter, shorter C6 -> G6 "done" chime for finished AI replies.
fn ai_done_wav() -> Vec<u8> {
    pcm_wav(&[(1046.50, 0.0), (1567.98, 0.09)], 0.78, 0.27)
}

/// Write `synth()` to a temp WAV and play it. A generated file is used first so
/// the alert is audible even when the Windows sound scheme is set to "No
/// sounds"; the system alias is only a fallback.
fn play_generated(
    file: &std::path::Path,
    synth: fn() -> Vec<u8>,
    wide: &'static OnceLock<Vec<u16>>,
    alias: PCWSTR,
) {
    if !file.exists() {
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(file, synth());
    }

    if file.exists() {
        // Keep the UTF-16 path alive for the whole process; PlaySound may read
        // it asynchronously.
        let wide = wide.get_or_init(|| {
            file.as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        });
        let ok = unsafe {
            PlaySoundW(
                PCWSTR(wide.as_ptr()),
                None,
                SND_FILENAME | SND_ASYNC | SND_NODEFAULT,
            )
        };
        if ok.as_bool() {
            return;
        }
    }

    unsafe {
        let _ = PlaySoundW(alias, None, SND_ALIAS | SND_ASYNC | SND_SYSTEM);
    }
}

/// Play the timer chime.
pub fn play_notification_sound() {
    static WIDE: OnceLock<Vec<u16>> = OnceLock::new();
    play_generated(
        &std::env::temp_dir()
            .join("MellowBar")
            .join("timer_chime.wav"),
        chime_wav,
        &WIDE,
        w!("Notification.Reminder"),
    );
}

/// Play the "AI reply is ready" chime.
pub fn play_ai_done_sound() {
    static WIDE: OnceLock<Vec<u16>> = OnceLock::new();
    play_generated(
        &std::env::temp_dir()
            .join("MellowBar")
            .join("ai_done.wav"),
        ai_done_wav,
        &WIDE,
        w!("Notification.Default"),
    );
}

pub fn format_rate(bytes: f64) -> String {
    if bytes >= 1024.0 * 1024.0 {
        format!("{:.1} МБ/с", bytes / (1024.0 * 1024.0))
    } else if bytes >= 1024.0 {
        format!("{:.0} КБ/с", bytes / 1024.0)
    } else {
        format!("{:.0} Б/с", bytes)
    }
}

#[allow(dead_code)]
fn unused(_: *const c_void) {
    let _ = null::<c_void>();
    let _: WIN32_ERROR = WIN32_ERROR(0);
}

#[cfg(test)]
mod tests {
    use super::{
        ai_done_wav, chime_wav, cp1251_char, dropfiles_payload, escape_prompt, format_clock,
        is_temp_download, layout_label, parse_country, unescape_prompt, vpn_interface_up, DROPFILES,
    };

    #[test]
    fn prompt_roundtrips_through_ini_escaping() {
        let text = "Ты — ассистент.\nОтвечай кратко.\nПуть C:\\tmp\\file.";
        let stored = escape_prompt(text);
        assert!(!stored.contains('\n'));
        assert_eq!(unescape_prompt(&stored), text);
        assert_eq!(unescape_prompt("plain text"), "plain text");
    }

    #[test]
    fn decodes_legacy_cp1251_bytes() {
        let bytes = [
            0xD1u8, 0xE0, 0xED, 0xEA, 0xF2, 0x2D, 0xCF, 0xE5, 0xF2, 0xE5, 0xF0, 0xE1, 0xF3, 0xF0,
            0xE3,
        ];
        let text: String = bytes.iter().map(|b| cp1251_char(*b).unwrap()).collect();
        assert_eq!(text, "Санкт-Петербург");
        assert!(cp1251_char(0x98).is_none());
    }

    #[test]
    fn generated_alerts_are_valid_pcm_wav() {
        for wav in [chime_wav(), ai_done_wav()] {
            assert_eq!(&wav[0..4], b"RIFF");
            assert_eq!(&wav[8..12], b"WAVE");
            assert_eq!(&wav[36..40], b"data");
            assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 44_100);
            assert_eq!(u16::from_le_bytes(wav[22..24].try_into().unwrap()), 1);
            assert_eq!(u16::from_le_bytes(wav[34..36].try_into().unwrap()), 16);
            let data = u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize;
            assert_eq!(wav.len(), 44 + data);
        }
        assert!(ai_done_wav().len() < chime_wav().len());
    }

    #[test]
    fn formats_24_hour_clock() {
        assert_eq!(format_clock(0, 5, 9, false, false), "00:05");
        assert_eq!(format_clock(21, 5, 9, true, false), "21:05:09");
    }

    #[test]
    fn formats_12_hour_clock() {
        assert_eq!(format_clock(9, 5, 0, false, true), "9:05 AM");
        assert_eq!(format_clock(0, 5, 0, false, true), "12:05 AM");
        assert_eq!(format_clock(12, 5, 0, false, true), "12:05 PM");
        assert_eq!(format_clock(21, 5, 9, true, true), "9:05:09 PM");
    }

    #[test]
    fn builds_cf_hdrop_payload() {
        let paths = vec!["C:\\one.txt".to_string(), "C:\\два.txt".to_string()];
        let payload = dropfiles_payload(&paths);
        let header = std::mem::size_of::<DROPFILES>();
        let df = unsafe { std::ptr::read_unaligned(payload.as_ptr() as *const DROPFILES) };
        let p_files = { df.pFiles };
        let f_wide = { df.fWide };
        assert_eq!(p_files as usize, header);
        assert_eq!(f_wide.0, 1);

        let wide = unsafe {
            std::slice::from_raw_parts(
                payload.as_ptr().add(header) as *const u16,
                (payload.len() - header) / 2,
            )
        };
        let mut decoded = Vec::new();
        let mut start = 0usize;
        for (i, &unit) in wide.iter().enumerate() {
            if unit == 0 {
                if i == start {
                    break;
                }
                decoded.push(String::from_utf16_lossy(&wide[start..i]));
                start = i + 1;
            }
        }
        assert_eq!(decoded, paths);
        // The list must end with an extra NUL after the last path.
        assert_eq!(*wide.last().unwrap(), 0);
    }

    #[test]
    fn notes_roundtrip_on_disk() {
        let old_appdata = std::env::var("APPDATA").ok();
        let base = std::env::temp_dir().join(format!("di_notes_test_{}", std::process::id()));
        std::env::set_var("APPDATA", &base);
        let note = super::Note {
            id: 4242,
            text: "строка 1\nстрока 2".to_string(),
        };
        super::save_note(&note);
        let loaded = super::load_notes();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, 4242);
        assert_eq!(loaded[0].text, note.text);
        super::delete_note(note.id);
        assert!(super::load_notes().is_empty());
        let _ = std::fs::remove_dir_all(&base);
        match old_appdata {
            Some(value) => std::env::set_var("APPDATA", value),
            None => std::env::remove_var("APPDATA"),
        }
    }

    #[test]
    fn maps_keyboard_layout_codes() {
        assert_eq!(layout_label(0x0409), "EN");
        assert_eq!(layout_label(0x0419), "RU");
        assert_eq!(layout_label(0x041D), "SV");
    }

    #[test]
    fn parses_vpn_country_bodies() {
        assert_eq!(parse_country("SE\n"), Some("SE".to_string()));
        assert_eq!(
            parse_country("{\"ip\":\"1.2.3.4\",\"country\":\"NO\"}"),
            Some("NO".to_string())
        );
        assert_eq!(parse_country(""), None);
    }

    #[test]
    fn vpn_adapter_probe_is_safe() {
        // The result depends on the machine; the point is that enumeration and
        // the MIB table are freed without panicking.
        let _ = vpn_interface_up();
    }

    /// End-to-end check of the CF_HDROP clipboard path. Ignored by default
    /// because it replaces whatever the user currently has on the clipboard.
    #[test]
    #[ignore = "replaces the system clipboard; run manually"]
    fn clipboard_receives_copied_file() {
        use windows::Win32::System::DataExchange::{
            CloseClipboard, GetClipboardData, OpenClipboard,
        };
        use windows::Win32::System::Ole::CF_HDROP;
        use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};

        let file = std::env::temp_dir().join("mellowbar_clip_test.txt");
        std::fs::write(&file, b"island").unwrap();
        let path = file.to_string_lossy().to_string();

        assert!(super::write_clipboard_files(
            windows::Win32::Foundation::HWND(std::ptr::null_mut()),
            std::slice::from_ref(&path)
        ));

        unsafe {
            assert!(OpenClipboard(None).is_ok());
            let handle = GetClipboardData(CF_HDROP.0 as u32).unwrap();
            assert!(!handle.0.is_null());
            let hdrop = HDROP(handle.0);
            let needed = DragQueryFileW(hdrop, 0, None) as usize;
            assert!(needed > 0);
            let mut buf = vec![0u16; needed + 1];
            let got = DragQueryFileW(hdrop, 0, Some(&mut buf)) as usize;
            assert_eq!(got, needed);
            let _ = CloseClipboard();
            assert_eq!(String::from_utf16_lossy(&buf[..got]), path);
        }
    }

    #[test]
    fn screenshot_dib_becomes_a_valid_bmp() {
        // A 2x1 32-bit CF_DIB with a transparent alpha channel, like PrtScr.
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
        dib.extend_from_slice(&2i32.to_le_bytes()); // biWidth
        dib.extend_from_slice(&1i32.to_le_bytes()); // biHeight
        dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
        dib.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
        dib.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
        dib.extend_from_slice(&8u32.to_le_bytes()); // biSizeImage
        for _ in 0..4 {
            dib.extend_from_slice(&0u32.to_le_bytes());
        }
        dib.extend_from_slice(&[0x30, 0x40, 0x50, 0x00, 0x60, 0x70, 0x80, 0x00]);

        let (bmp, w, h) = super::dib_to_bmp(&dib).unwrap();
        assert_eq!(w, 2);
        assert_eq!(h, 1);
        assert_eq!(&bmp[..2], b"BM");
        let file_size = u32::from_le_bytes(bmp[2..6].try_into().unwrap()) as usize;
        let off_bits = u32::from_le_bytes(bmp[10..14].try_into().unwrap()) as usize;
        assert_eq!(file_size, bmp.len());
        assert_eq!(off_bits, 54);
        // Alpha was forced opaque, so Windows shows the pixels instead of a
        // fully transparent picture.
        assert_eq!(bmp[54 + 3], 0xFF);
        assert_eq!(bmp[54 + 7], 0xFF);
    }

    #[test]
    fn download_temp_extensions_are_recognised() {
        for name in [
            "video.mp4.crdownload",
            "video.mp4.part",
            "setup.exe.partial",
            "file.download",
            "file.opdownload",
            "file.tmp",
            "x.!ut",
        ] {
            assert!(is_temp_download(std::path::Path::new(name)), "{name}");
        }
        for name in ["video.mp4", "photo.JPG", "archive.zip", "notes.txt"] {
            assert!(!is_temp_download(std::path::Path::new(name)), "{name}");
        }
    }
}

