// Detached settings window.
//
// The island itself only keeps the compact panel; all configuration lives in
// this separate, activatable window. It is a layered HWND with its own D2D
// renderer so the window can be moved, focused and closed independently while
// every change is applied to the live island instantly.

use std::ptr::null_mut;
use std::time::{Duration, Instant};

use windows::core::w;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{ScreenToClient, HBRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_CONTROL, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::app::{self, AiField, App, Sel, SettingsSection, Tab};
use crate::backdrop;
use crate::dup;
use crate::quick;
use crate::render::{Align, Color, Renderer};
use crate::system::{self, IslandShape, IslandSkin, IslandTheme, TimeFormat};
use crate::ui;
use crate::update::{self, State};

pub const W: f32 = 960.0;
pub const H: f32 = 640.0;
/// The window is rendered this much larger than its layout grid, so every
/// label, control and icon reads comfortably at a normal viewing distance.
/// The window itself stays around 1250×830 px on a 1440p display.
pub const ZOOM: f32 = 1.3;
const MARGIN: f32 = 18.0;
const CARD_W: f32 = W - MARGIN * 2.0;
const CARD_H: f32 = H - MARGIN * 2.0;
const SIDEBAR_W: f32 = 250.0;
const HEADER_H: f32 = 78.0;
const CONTENT_X: f32 = MARGIN + SIDEBAR_W + 30.0;
const CONTENT_W: f32 = W - MARGIN * 2.0 - SIDEBAR_W - 60.0;
const CONTENT_TOP: f32 = 162.0;
const CONTENT_BOTTOM: f32 = H - MARGIN - 16.0;
const CONTENT_H: f32 = CONTENT_BOTTOM - CONTENT_TOP;
const GAP: f32 = 14.0;

/// Zoom for the settings window at the current system DPI: 130 % by default,
/// shrunk only if that would make the window taller/wider than the screen.
fn fit_zoom(dpi: f32) -> f32 {
    let sw = unsafe { GetSystemMetrics(SM_CXSCREEN) } as f32;
    let sh = unsafe { GetSystemMetrics(SM_CYSCREEN) } as f32;
    if sw <= 0.0 || sh <= 0.0 {
        return ZOOM;
    }
    let fit_w = (sw - 40.0) / (W * dpi);
    let fit_h = (sh - 90.0) / (H * dpi);
    ZOOM.min(fit_w).min(fit_h).clamp(0.8, ZOOM)
}

const ACCENTS: [u32; 10] = [
    0xFF9F0A, 0xF5F5F7, 0xFF453A, 0xFF6FB5, 0xBF5AF2, 0x5E5CE6, 0x0A84FF, 0x64D2FF,
    0x30D158, 0xFFD60A,
];

/// Pre-scaled crops of the full logo (mark, orbit and stars) with transparent
/// background. The tile picks the asset that matches its physical pixel size,
/// so Direct2D only ever resamples by a small factor and the edges stay sharp.
const LOGO_64: &[u8] = include_bytes!("../assets/logo_64.png");
const LOGO_128: &[u8] = include_bytes!("../assets/logo_128.png");
const LOGO_256: &[u8] = include_bytes!("../assets/logo_256.png");
const LOGO_512: &[u8] = include_bytes!("../assets/logo_512.png");
const LOGO_64_KEY: &str = "asset:mellowbar-logo-64";
const LOGO_128_KEY: &str = "asset:mellowbar-logo-128";
const LOGO_256_KEY: &str = "asset:mellowbar-logo-256";
const LOGO_512_KEY: &str = "asset:mellowbar-logo-512";
/// Width / height of the cropped artwork.
const LOGO_ASPECT: f32 = 1189.0 / 969.0;

const ISLAND_COLORS: [Option<u32>; 12] = [
    None,
    Some(0x2C2C2E),
    Some(0x1F2A44),
    Some(0x3B2352),
    Some(0x1E3A2F),
    Some(0x4A1F1F),
    Some(0x2C3B3B),
    Some(0xEFE6D8),
    Some(0xD9CFEA),
    Some(0xF7D9E6),
    Some(0xD6E7F2),
    Some(0xE4EBC4),
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Section {
    General,
    Appearance,
    Widgets,
    Apps,
    Ai,
    Updates,
    About,
}

impl Section {
    const NAV: [Section; 7] = [
        Section::General,
        Section::Appearance,
        Section::Widgets,
        Section::Apps,
        Section::Ai,
        Section::Updates,
        Section::About,
    ];

    fn from_request(section: SettingsSection) -> Self {
        match section {
            SettingsSection::General => Section::General,
            SettingsSection::Appearance => Section::Appearance,
            SettingsSection::Ai => Section::Ai,
            SettingsSection::Updates => Section::Updates,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Section::General => "Общие",
            Section::Appearance => "Оформление",
            Section::Widgets => "Виджеты",
            Section::Apps => "Приложения",
            Section::Ai => "ИИ-ассистент",
            Section::Updates => "Обновления",
            Section::About => "О программе",
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Section::General => "Поведение острова, задержки и запуск вместе с Windows.",
            Section::Appearance => "Форма, цвета, прозрачность и размеры — всё меняется сразу.",
            Section::Widgets => "Что показывать в свёрнутом острове и на его страницах.",
            Section::Apps => "В каких программах остров уходит за край экрана.",
            Section::Ai => "Подключение к OpenAI-совместимому серверу и режим агента.",
            Section::Updates => "Версия, проверка релизов и источник сборки.",
            Section::About => "Версия, ссылки и сведения о сборке.",
        }
    }

    fn group(self) -> usize {
        match self {
            Section::General | Section::Appearance | Section::Widgets => 0,
            Section::Apps | Section::Ai => 1,
            Section::Updates | Section::About => 2,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Toggle {
    Clock,
    Seconds,
    Battery,
    IdleDots,
    Autostart,
    HideGames,
    HideForApps,
    Snow,
    Garland,
    Dock,
    Agent,
    Confirm,
    IslandBlur,
    WindowBlur,
    QuickLauncher,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Slider {
    Scale,
    Width,
    Opacity,
    Eq,
    OpenDelay,
    CloseDelay,
    WindowOpacity,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Hit {
    Nav(Section),
    Close,
    Search,
    Reset,
    Preview(bool),
    Shape(IslandShape),
    Skin(IslandSkin),
    Theme(IslandTheme),
    IslandColor(usize),
    Accent(usize),
    Hue,
    Slider(Slider),
    TimeFormat(TimeFormat),
    Toggle(Toggle),
    AiMode(system::AiMode),
    Text(AiField),
    Browser(usize),
    RemoveApp(usize),
    PickOpen,
    PickFile,
    Pick(usize),
    PickDone,
    QuickHotkey,
    DockAdd,
    DockRemove(usize),
    Tab(usize),
    Welcome,
    Quit,
    UpdateNow,
    UpdateCheck,
    UpdatePage,
    Github,
    Issues,
    License,
    OpenChat,
    Scroll,
    Result(usize),
}

struct Entry {
    title: &'static str,
    section: Section,
    keys: &'static str,
}

/// Search catalogue. It only drives the finder: every row is rendered from the
/// real settings, so the list can never drift into "ghost" options.
const ENTRIES: &[Entry] = &[
    Entry { title: "Задержка открытия", section: Section::General, keys: "открытие задержка hover наведение" },
    Entry { title: "Задержка закрытия", section: Section::General, keys: "закрытие задержка уход курсор" },
    Entry { title: "Запускать с Windows", section: Section::General, keys: "автозапуск старт windows автозагрузка" },
    Entry { title: "Быстрый запуск (Alt+Space)", section: Section::General, keys: "быстрый запуск поиск launcher spotlight everything палитра горячая клавиша alt space файлы приложения" },
    Entry { title: "Скрывать в играх", section: Section::General, keys: "игры fullscreen полный экран скрыть" },
    Entry { title: "Выход", section: Section::General, keys: "выйти закрыть quit завершить" },
    Entry { title: "Форма острова", section: Section::Appearance, keys: "форма капсула чёлка вырез notch capsule" },
    Entry { title: "Скин острова", section: Section::Appearance, keys: "скин жидкий желе анимация внешний вид" },
    Entry { title: "Размер интерфейса", section: Section::Appearance, keys: "размер масштаб текст крупнее scale" },
    Entry { title: "Ширина острова", section: Section::Appearance, keys: "ширина панель размер" },
    Entry { title: "Прозрачность (экспериментально)", section: Section::Appearance, keys: "прозрачность стекло размытие opacity экспериментальная experimental" },
    Entry { title: "Размытие фона", section: Section::Appearance, keys: "размытие блюр фон стекло blur экспериментальная" },
    Entry { title: "Прозрачность окна (экспериментально)", section: Section::Appearance, keys: "прозрачность окно настройки стекло экспериментальная" },
    Entry { title: "Размытие окна", section: Section::Appearance, keys: "размытие окно настройки блюр экспериментальная" },
    Entry { title: "Тема острова", section: Section::Appearance, keys: "тема тёмная светлая система оформление" },
    Entry { title: "Цвет острова", section: Section::Appearance, keys: "цвет фон палитра остров" },
    Entry { title: "Акцентный цвет", section: Section::Appearance, keys: "акцент цвет кнопки выделение" },
    Entry { title: "Эквалайзер", section: Section::Appearance, keys: "эквалайзер полоски музыка реакция" },
    Entry { title: "Снег и гирлянда", section: Section::Appearance, keys: "новый год снег гирлянда праздник" },
    Entry { title: "Часы в острове", section: Section::Widgets, keys: "часы время свёрнутый остров" },
    Entry { title: "Секунды в часах", section: Section::Widgets, keys: "секунды время часы" },
    Entry { title: "Формат времени", section: Section::Widgets, keys: "24 12 часов формат время" },
    Entry { title: "Заряд батареи", section: Section::Widgets, keys: "батарея заряд аккумулятор ноутбук" },
    Entry { title: "Точки микрофона и камеры", section: Section::Widgets, keys: "микрофон камера индикаторы приватность" },
    Entry { title: "Вкладки острова", section: Section::Widgets, keys: "вкладки музыка таймер буфер заметки файлы метрики погода discord" },
    Entry { title: "Быстрый доступ", section: Section::Widgets, keys: "ярлыки док dock приложения музыка" },
    Entry { title: "Имя в приветствии", section: Section::Widgets, keys: "имя ник приветствие welcome" },
    Entry { title: "Остров в выбранных программах", section: Section::Apps, keys: "программы приложения скрыть браузер" },
    Entry { title: "Список программ", section: Section::Apps, keys: "excluded apps список процессы" },
    Entry { title: "Адрес API", section: Section::Ai, keys: "openai api сервер url нейросеть" },
    Entry { title: "Ключ", section: Section::Ai, keys: "api ключ токен openai" },
    Entry { title: "Модель", section: Section::Ai, keys: "модель gpt нейросеть" },
    Entry { title: "Режим API", section: Section::Ai, keys: "chat completions responses режим" },
    Entry { title: "Рабочая папка", section: Section::Ai, keys: "папка проект workspace агент" },
    Entry { title: "Системный промпт", section: Section::Ai, keys: "промпт характер инструкция ассистент" },
    Entry { title: "Режим агента", section: Section::Ai, keys: "агент файлы команды инструменты" },
    Entry { title: "Подтверждать опасное", section: Section::Ai, keys: "подтверждение удаление команды безопасность" },
    Entry { title: "Версия", section: Section::Updates, keys: "версия обновление релиз update" },
    Entry { title: "Проверить обновления", section: Section::Updates, keys: "проверить обновление github релиз" },
    Entry { title: "Источник сборок", section: Section::Updates, keys: "репозиторий github источник update_repo" },
    Entry { title: "GitHub", section: Section::About, keys: "github ссылка исходники репозиторий" },
    Entry { title: "Лицензия", section: Section::About, keys: "лицензия gpl код" },
];

#[derive(Clone, Copy)]
struct Pal {
    bg0: Color,
    bg1: Color,
    side: Color,
    card: Color,
    line: Color,
    text: Color,
    muted: Color,
    dim: Color,
    light: bool,
    accent: Color,
    accent_text: Color,
}

impl Pal {
    fn ov(&self, a: f32) -> Color {
        if self.light {
            Color::rgba(0x000000, a)
        } else {
            Color::rgba(0xFFFFFF, a)
        }
    }

    /// Same palette with every alpha scaled, used by the page transition.
    fn faded(self, k: f32) -> Pal {
        let k = k.clamp(0.0, 1.0);
        let f = |c: Color| c.with_a(c.a * k);
        Pal {
            bg0: f(self.bg0),
            bg1: f(self.bg1),
            side: f(self.side),
            card: f(self.card),
            line: f(self.line),
            text: f(self.text),
            muted: f(self.muted),
            dim: f(self.dim),
            light: self.light,
            accent: f(self.accent),
            accent_text: f(self.accent_text),
        }
    }

    fn mix_pal(self, other: Pal, t: f32) -> Pal {
        let t = t.clamp(0.0, 1.0);
        Pal {
            bg0: mix(self.bg0, other.bg0, t),
            bg1: mix(self.bg1, other.bg1, t),
            side: mix(self.side, other.side, t),
            card: mix(self.card, other.card, t),
            line: mix(self.line, other.line, t),
            text: mix(self.text, other.text, t),
            muted: mix(self.muted, other.muted, t),
            dim: mix(self.dim, other.dim, t),
            light: if t > 0.5 { other.light } else { self.light },
            accent: mix(self.accent, other.accent, t),
            accent_text: mix(self.accent_text, other.accent_text, t),
        }
    }
}

fn luminance(hex: u32) -> f32 {
    let r = ((hex >> 16) & 0xFF) as f32 / 255.0;
    let g = ((hex >> 8) & 0xFF) as f32 / 255.0;
    let b = (hex & 0xFF) as f32 / 255.0;
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn palette_for(light: bool, accent: Color) -> Pal {
    let (h, s, v) = accent.to_hsv();
    let accent_text = if light {
        Color::from_hsv(h, s, (v * 0.74).min(0.72))
    } else {
        accent
    };
    if light {
        Pal {
            bg0: Color::rgb(0xFBFBFD),
            bg1: Color::rgb(0xEFF0F5),
            side: Color::rgba(0x000000, 0.022),
            card: Color::rgba(0xFFFFFF, 0.72),
            line: Color::rgba(0x000000, 0.085),
            text: Color::rgb(0x151519),
            muted: Color::rgba(0x000000, 0.56),
            dim: Color::rgba(0x000000, 0.36),
            light: true,
            accent,
            accent_text,
        }
    } else {
        Pal {
            bg0: Color::rgb(0x232325),
            bg1: Color::rgb(0x18181A),
            side: Color::rgba(0xFFFFFF, 0.018),
            card: Color::rgba(0xFFFFFF, 0.045),
            line: Color::rgba(0xFFFFFF, 0.082),
            text: Color::rgb(0xF4F4F6),
            muted: Color::rgba(0xFFFFFF, 0.60),
            dim: Color::rgba(0xFFFFFF, 0.36),
            light: false,
            accent,
            accent_text,
        }
    }
}

fn palette_animated(accent: Color, theme_t: f32) -> Pal {
    let dark = palette_for(false, accent);
    let light = palette_for(true, accent);
    dark.mix_pal(light, theme_t.clamp(0.0, 1.0))
}

#[derive(Clone, Copy, Debug)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

/// The window's frosted glass is visible only while blur is on and the veil is
/// not fully opaque. Outside of that no desktop capture (and no capture
/// exclusion) is needed at all.
fn glass_on(app: &App) -> bool {
    app.settings.window_blur && app.settings.window_opacity < 100
}

impl Rect {
    fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    fn contains(self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.x + self.w && y >= self.y && y <= self.y + self.h
    }
}

pub struct SettingsUi {
    hwnd: HWND,
    renderer: Option<Renderer>,
    open: bool,
    scaled: bool,
    /// Window intro/outro progress (0 = hidden, 1 = fully shown).
    open_t: f32,
    closing: bool,
    /// Cross-fade of the page body after a nav click.
    page_t: f32,
    /// Animated y of the active nav pill, and its visibility.
    nav_y: f32,
    nav_a: f32,
    /// Animated theme mix (0 = dark, 1 = light) and accent colour.
    theme_t: f32,
    accent_cur: Color,
    slider_anims: Vec<(Slider, f32, f32)>,
    /// Animated selection index of each segmented control, keyed by its first
    /// hit. Stores an index, not a fraction, so switching pages slides the pill.
    seg_anims: Vec<(Hit, f32, f32)>,
    /// Where the sidebar highlight and its visibility are heading; the actual
    /// easing runs in `tick`, like every other control animation.
    nav_target: f32,
    nav_a_target: f32,
    /// Set when the captured wallpaper behind the window is stale.
    backdrop_dirty: bool,
    backdrop_ok: bool,
    /// Bumped whenever the captured backdrop changes, part of the frame-cache key.
    backdrop_gen: u32,
    /// When the periodic desktop capture runs next.
    next_backdrop: Instant,
    /// DXGI desktop duplication for 60 fps frosted glass (GDI as fallback).
    duplicator: Option<dup::DesktopDuplicator>,
    dup_retry: Instant,
    cap_buf: Vec<u8>,
    /// Window rect of the last backdrop capture; if the window moved, even an
    /// unchanged desktop needs a fresh crop from the new position.
    last_backdrop_rect: (i32, i32, i32, i32),
    /// Whether the window is currently hidden from screen capture.
    excluded: bool,
    /// Cached static frame (shadows, frosted glass, sidebar) blitted each frame.
    bg_valid: bool,
    bg_key: u64,
    bg_pixels: Vec<u8>,
    section: Section,
    scroll: f32,
    scroll_target: f32,
    max_scroll: f32,
    hover: Option<Hit>,
    press: Option<Hit>,
    hits: Vec<(Hit, Rect)>,
    search: String,
    search_sel: Sel,
    search_active: bool,
    search_scroll: f32,
    pending_search: Option<(f32, f32, bool)>,
    pending_text: Option<(AiField, f32, f32, bool)>,
    dragging_text: Option<AiField>,
    /// Waiting for the user to press the new quick-launcher hotkey.
    hotkey_recording: bool,
    preview_open: bool,
    preview_t: f32,
    picker: Option<Vec<String>>,
    picker_scroll: f32,
    picker_max: f32,
    dragging: bool,
    drag_off: (i32, i32),
    quit_armed: Option<Instant>,
    dirty: bool,
    dt: f32,
    last: Instant,
    next_blink: Instant,
    toggle_anims: Vec<(Hit, f32, f32)>,
    scroll_grab: Option<f32>,
    text_hits: Vec<(AiField, Rect, bool)>,
    scale: f32,
}

static mut UI: *mut SettingsUi = null_mut();
static mut APP: *mut App = null_mut();

impl SettingsUi {
    fn blank() -> Self {
        Self {
            hwnd: HWND(null_mut()),
            renderer: None,
            open: false,
            scaled: false,
            open_t: 0.0,
            closing: false,
            page_t: 1.0,
            nav_y: -1.0,
            nav_a: 1.0,
            nav_target: -1.0,
            nav_a_target: 1.0,
            theme_t: 0.0,
            accent_cur: Color::rgb(0x0A84FF),
            slider_anims: Vec::new(),
            seg_anims: Vec::new(),
            backdrop_dirty: true,
            backdrop_ok: false,
            backdrop_gen: 0,
            next_backdrop: Instant::now(),
            duplicator: None,
            dup_retry: Instant::now(),
            cap_buf: Vec::new(),
            last_backdrop_rect: (i32::MIN, i32::MIN, 0, 0),
            excluded: false,
            bg_valid: false,
            bg_key: 0,
            bg_pixels: Vec::new(),
            section: Section::General,
            scroll: 0.0,
            scroll_target: 0.0,
            max_scroll: 0.0,
            hover: None,
            press: None,
            hits: Vec::new(),
            search: String::new(),
            search_sel: Sel::default(),
            search_active: false,
            search_scroll: 0.0,
            pending_search: None,
            pending_text: None,
            dragging_text: None,
            hotkey_recording: false,
            preview_open: false,
            preview_t: 0.0,
            picker: None,
            picker_scroll: 0.0,
            picker_max: 0.0,
            dragging: false,
            drag_off: (0, 0),
            quit_armed: None,
            dirty: true,
            dt: 0.0,
            last: Instant::now(),
            next_blink: Instant::now(),
            toggle_anims: Vec::new(),
            scroll_grab: None,
            text_hits: Vec::new(),
            scale: 1.0,
        }
    }

    fn set_section(&mut self, section: Section) {
        if self.section != section {
            self.section = section;
            self.scroll = 0.0;
            self.scroll_target = 0.0;
            self.max_scroll = 0.0;
            self.page_t = 0.0;
            self.toggle_anims.clear();
            self.search_active = false;
        }
        self.dirty = true;
    }

    fn ensure_renderer(&mut self, scale: f32) {
        if self.renderer.is_none() || (self.scale - scale).abs() > 0.001 {
            if let Ok(r) = Renderer::new(W, H, scale) {
                self.renderer = Some(r);
                self.scale = scale;
                self.backdrop_dirty = true;
                self.bg_valid = false;
                self.dirty = true;
            }
        }
    }

    fn close(&mut self, app: &mut App) {
        if !self.open || self.closing {
            return;
        }
        // Fade out instead of disappearing in a single frame. The window stays
        // alive (and keeps input) until `tick` finishes the outro.
        self.closing = true;
        self.picker = None;
        self.search_active = false;
        self.dragging = false;
        self.press = None;
        self.hotkey_recording = false;
        app.unfocus_ai();
        app.dirty = true;
        self.dirty = true;
    }

    fn theme_target(&self, app: &App) -> f32 {
        match app.settings.theme {
            IslandTheme::Dark => 0.0,
            IslandTheme::Light => 1.0,
            IslandTheme::Auto => {
                if app.system_light {
                    1.0
                } else {
                    0.0
                }
            }
        }
    }

    /// Re-capture the desktop behind the window and blur it. Returns true only
    /// when a new backdrop image was uploaded (an unchanged desktop yields
    /// `false`, so no redraw is scheduled). Uses DXGI desktop duplication for
    /// video-rate updates and falls back to GDI capture when needed.
    fn refresh_backdrop(&mut self) -> bool {
        self.backdrop_dirty = false;
        self.backdrop_gen = self.backdrop_gen.wrapping_add(1);
        let Some(mut r) = self.renderer.take() else {
            return false;
        };
        if self.hwnd.0.is_null() {
            self.renderer = Some(r);
            return false;
        }
        let app = unsafe {
            if APP.is_null() {
                None
            } else {
                Some(&*APP)
            }
        };
        let blur_on = app.map(glass_on).unwrap_or(true);
        if !blur_on {
            r.clear_backdrop();
            self.backdrop_ok = false;
            self.duplicator = None;
            self.renderer = Some(r);
            return false;
        }
        let mut rc = RECT::default();
        if unsafe { GetWindowRect(self.hwnd, &mut rc) }.is_err() {
            self.renderer = Some(r);
            return false;
        }
        let w = (rc.right - rc.left).max(8) as u32;
        let h = (rc.bottom - rc.top).max(8) as u32;
        let rect_key = (rc.left, rc.top, w as i32, h as i32);
        let rect_changed = self.last_backdrop_rect != rect_key;
        let scale = r.scale();
        let cw = ((W * 0.24) * scale).round().max(8.0) as u32;
        let ch = ((H * 0.24) * scale).round().max(8.0) as u32;
        let sigma = 14.0 * scale * 0.24;
        let cx = rc.left + w as i32 / 2;
        let cy = rc.top + h as i32 / 2;
        let now = Instant::now();
        if self.duplicator.is_none() && now >= self.dup_retry {
            self.duplicator = dup::DesktopDuplicator::new_at(cx, cy);
            if self.duplicator.is_none() {
                self.dup_retry = now + Duration::from_millis(800);
            }
        }
        if let Some(d) = self.duplicator.as_ref() {
            if !d.covers(cx, cy) {
                self.duplicator = None;
            }
        }
        // While dragging, the desktop under the window does not change, so
        // duplication reports "no new frame"; use GDI to follow the window.
        if !self.dragging {
            if let Some(d) = self.duplicator.as_mut() {
                match d.capture_scaled(rc.left, rc.top, w, h, cw, ch, &mut self.cap_buf) {
                    dup::Capture::Frame => {
                        let img = backdrop::blur(
                            &self.cap_buf,
                            cw as usize * 4,
                            cw as usize,
                            ch as usize,
                            sigma,
                        );
                        r.set_backdrop(&img, cw, ch);
                        self.backdrop_ok = true;
                        self.last_backdrop_rect = rect_key;
                        self.renderer = Some(r);
                        return true;
                    }
                    dup::Capture::NoChange if !rect_changed => {
                        self.backdrop_ok = true;
                        self.renderer = Some(r);
                        return false;
                    }
                    dup::Capture::NoChange => {}
                    dup::Capture::Lost => {
                        self.duplicator = None;
                        self.dup_retry = Instant::now() + Duration::from_millis(600);
                    }
                }
            }
        }
        // GDI fallback (or a moved window over a static desktop).
        if let Some((src, stride)) = r.capture_scaled(rc.left, rc.top, w, h, cw, ch) {
            let img = backdrop::blur(src, stride, cw as usize, ch as usize, sigma);
            r.set_backdrop(&img, cw, ch);
            self.backdrop_ok = true;
            self.last_backdrop_rect = rect_key;
        }
        self.renderer = Some(r);
        true
    }

    fn render(&mut self, app: &mut App) {
        let Some(mut r) = self.renderer.take() else {
            return;
        };
        let ease = ease_out(self.open_t);
        // A barely visible scale gives the window a soft materialise instead of
        // a flat opacity ramp.
        let k = 1.0 - 0.028 * (1.0 - ease);
        let p = palette_animated(self.accent_cur, self.theme_t);
        let veil = if app.settings.window_blur {
            app.settings.window_opacity as f32 / 100.0
        } else {
            1.0
        };
        let frosted = self.backdrop_ok;
        let key = self.bg_key(&p, frosted, veil);
        let mut cached = self.bg_valid && key == self.bg_key;
        if cached {
            r.begin();
            cached = r.draw_bg_bitmap();
        }
        if !cached {
            // Render the static frame alone once, remember its pixels and keep
            // them as a bitmap. Every following frame starts with a 1:1 blit
            // instead of re-rasterising the glass, gradients and shadow.
            r.begin();
            if k < 0.9999 {
                r.push_transform(W * 0.5 * (1.0 - k), H * 0.5 * (1.0 - k), k);
            }
            self.frame(&mut r, &p, frosted, veil);
            if k < 0.9999 {
                r.pop_transform();
            }
            r.end();
            r.snapshot_pixels(&mut self.bg_pixels);
            let (pw, ph) = r.pixel_dims();
            r.set_bg_bitmap(&self.bg_pixels, pw, ph);
            self.bg_valid = true;
            self.bg_key = key;
            r.begin();
            if !r.draw_bg_bitmap() {
                if k < 0.9999 {
                    r.push_transform(W * 0.5 * (1.0 - k), H * 0.5 * (1.0 - k), k);
                }
                self.frame(&mut r, &p, frosted, veil);
                if k < 0.9999 {
                    r.pop_transform();
                }
            }
        }
        if k < 0.9999 {
            r.push_transform(W * 0.5 * (1.0 - k), H * 0.5 * (1.0 - k), k);
        }
        self.draw_controls(&mut r, app, &p);
        if k < 0.9999 {
            r.pop_transform();
        }
        r.end();
        if !self.hwnd.0.is_null() {
            r.present_faded_size(self.hwnd, W, H, ease);
        }
        self.renderer = Some(r);
        self.dirty = false;
    }

    /// Hash of everything the static frame depends on.
    fn bg_key(&self, p: &Pal, frosted: bool, veil: f32) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut add = |v: u64| {
            h ^= v;
            h = h.wrapping_mul(0x0100_0000_01b3);
        };
        for c in [p.bg0, p.bg1, p.side, p.line, p.text, p.accent] {
            for f in [c.r, c.g, c.b, c.a] {
                add(f.to_bits() as u64);
            }
        }
        add(p.light as u64);
        add(frosted as u64);
        add(veil.to_bits() as u64);
        add(self.backdrop_gen as u64);
        h
    }

    fn hit(&mut self, hit: Hit, rect: Rect) {
        self.hits.push((hit, rect));
    }

    fn hit_visible(&mut self, hit: Hit, rect: Rect) {
        if rect.y >= CONTENT_TOP - 2.0 && rect.y + rect.h <= CONTENT_BOTTOM + 2.0 {
            self.hits.push((hit, rect));
        }
    }

    fn find(&self, x: f32, y: f32) -> Option<Hit> {
        self.hits
            .iter()
            .rev()
            .find(|(_, r)| r.contains(x, y))
            .map(|(h, _)| *h)
    }

    fn hit_rect(&self, hit: Hit) -> Option<Rect> {
        self.hits.iter().find(|(h, _)| *h == hit).map(|(_, r)| *r)
    }

    /// Report the target of a toggle switch and return its current animated
    /// value. The easing itself runs in `tick`: it keeps moving on every loop
    /// iteration instead of depending on a new dirty frame from the UI.
    fn toggle_anim(&mut self, hit: Hit, on: bool) -> f32 {
        let target = if on { 1.0 } else { 0.0 };
        if let Some(i) = self.toggle_anims.iter().position(|(h, _, _)| *h == hit) {
            if (self.toggle_anims[i].2 - target).abs() > 0.0001 {
                self.toggle_anims[i].2 = target;
            }
            self.toggle_anims[i].1
        } else {
            self.toggle_anims.push((hit, target, target));
            target
        }
    }

    /// Same for sliders: the value in settings is committed at once, while the
    /// knob and the accent fill glide towards it in `tick`.
    fn slider_anim(&mut self, slider: Slider, target: f32) -> f32 {
        let target = target.clamp(0.0, 1.0);
        if let Some(i) = self.slider_anims.iter().position(|(s, _, _)| *s == slider) {
            if (self.slider_anims[i].2 - target).abs() > 0.0001 {
                self.slider_anims[i].2 = target;
            }
            self.slider_anims[i].1
        } else {
            self.slider_anims.push((slider, target, target));
            target
        }
    }

    /// Eased selected index of a segmented control. `-1` means "nothing
    /// selected", so the sliding pill can fade out instead of jumping.
    fn seg_anim(&mut self, key: Hit, target: f32) -> f32 {
        if let Some(i) = self.seg_anims.iter().position(|(h, _, _)| *h == key) {
            if (self.seg_anims[i].2 - target).abs() > 0.0001 {
                self.seg_anims[i].2 = target;
            }
            self.seg_anims[i].1
        } else {
            self.seg_anims.push((key, target, target));
            target
        }
    }

    /// Advance every control animation by the current frame time. Called once
    /// per loop iteration before drawing, so switches, sliders, segment pills
    /// and the sidebar highlight always reach their targets.
    fn advance_anims(&mut self) {
        let dt = self.dt;
        if dt <= 0.0 {
            return;
        }
        let mut moving = false;
        for (_, v, t) in self.toggle_anims.iter_mut() {
            moving |= step_to(v, *t, dt, 0.042, 0.003);
        }
        for (_, v, t) in self.slider_anims.iter_mut() {
            moving |= step_to(v, *t, dt, 0.035, 0.0015);
        }
        for (_, v, t) in self.seg_anims.iter_mut() {
            moving |= step_to(v, *t, dt, 0.07, 0.002);
        }
        if self.nav_target >= 0.0 {
            if self.nav_y < 0.0 {
                self.nav_y = self.nav_target;
            } else {
                moving |= step_to(&mut self.nav_y, self.nav_target, dt, 0.075, 0.2);
            }
        }
        let na = self.nav_a_target;
        moving |= step_to(&mut self.nav_a, na, dt, 0.09, 0.004);
        if moving {
            self.dirty = true;
        }
    }
}

/// Exponential ease of `value` towards `target`. Returns true while the value
/// is still visibly moving away from the target.
fn step_to(value: &mut f32, target: f32, dt: f32, tau: f32, eps: f32) -> bool {
    let diff = target - *value;
    if diff.abs() <= eps {
        *value = target;
        return false;
    }
    let k = 1.0 - (-dt / tau).exp();
    *value += diff * k;
    if (target - *value).abs() < eps {
        *value = target;
        false
    } else {
        true
    }
}

unsafe fn register_class(icon_big: HICON, icon_small: HICON) -> HINSTANCE {
    let hmodule = GetModuleHandleW(None).unwrap_or_default();
    let hinstance = HINSTANCE(hmodule.0);
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: icon_big,
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        hbrBackground: HBRUSH(null_mut()),
        lpszMenuName: windows::core::PCWSTR::null(),
        lpszClassName: w!("MellowBarSettings"),
        hIconSm: icon_small,
    };
    let _ = RegisterClassExW(&wc);
    hinstance
}

/// Renders every settings page into `docs/` without opening a real window.
pub fn snapshots(dir: &str, app: &mut App) {
    let theme = app.settings.theme;
    let excluded = std::mem::take(&mut app.settings.excluded_apps);
    let dock = std::mem::take(&mut app.settings.dock);
    let ai = (
        std::mem::take(&mut app.settings.ai_base),
        std::mem::take(&mut app.settings.ai_key),
        std::mem::take(&mut app.settings.ai_model),
        std::mem::take(&mut app.settings.ai_workspace),
        std::mem::take(&mut app.settings.ai_system),
    );
    let nickname = std::mem::take(&mut app.settings.nickname);

    let _ = std::fs::create_dir_all(dir);
    let scale = 2.3;
    let Ok(mut r) = Renderer::new(W, H, scale) else {
        return;
    };

    // Screenshots go into a public README: never leak the live API key,
    // workspace paths or pinned shortcuts.
    app.settings.theme = IslandTheme::Dark;
    app.settings.excluded_apps = vec!["chrome.exe".into(), "firefox.exe".into()];
    app.settings.ai_base = "https://api.openai.com/v1".into();
    app.settings.ai_model = "gpt-4o-mini".into();
    app.settings.nickname = "User".into();
    let pages = [
        (Section::General, "settings_general"),
        (Section::Appearance, "settings"),
        (Section::Widgets, "settings_widgets"),
        (Section::Apps, "settings_apps"),
        (Section::Ai, "settings_ai"),
        (Section::Updates, "settings_updates"),
        (Section::About, "settings_about"),
    ];
    for (section, name) in pages {
        let mut ui = SettingsUi::blank();
        ui.section = section;
        ui.scale = scale;
        ui.open = true;
        if section == Section::Appearance {
            ui.preview_open = true;
            ui.preview_t = 1.0;
        }
        r.begin();
        ui.draw(&mut r, app);
        r.end();
        let path = format!("{}\\{}.png", dir, name);
        r.save_png(&path, Some(Color::rgb(0x1B1B1D)));
    }

    // The lower half of the Appearance page: glass switches and the holiday
    // card. Two passes, because the maximum scroll is measured while drawing.
    let mut ui = SettingsUi::blank();
    ui.section = Section::Appearance;
    ui.scale = scale;
    ui.open = true;
    ui.preview_open = true;
    ui.preview_t = 1.0;
    r.begin();
    ui.draw(&mut r, app);
    r.end();
    ui.scroll = ui.max_scroll;
    ui.scroll_target = ui.scroll;
    r.begin();
    ui.draw(&mut r, app);
    r.end();
    let path = format!("{}\\settings_appearance_bottom.png", dir);
    r.save_png(&path, Some(Color::rgb(0x1B1B1D)));

    // The program picker on top of the Apps page.
    let mut ui = SettingsUi::blank();
    ui.section = Section::Apps;
    ui.scale = scale;
    ui.open = true;
    ui.picker = Some(system::BROWSER_PROCESSES.iter().map(|s| s.to_string()).collect());
    r.begin();
    ui.draw(&mut r, app);
    r.end();
    let path = format!("{}\\settings_picker.png", dir);
    r.save_png(&path, Some(Color::rgb(0x1B1B1D)));

    app.settings.theme = theme;
    app.settings.excluded_apps = excluded;
    app.settings.dock = dock;
    app.settings.ai_base = ai.0;
    app.settings.ai_key = ai.1;
    app.settings.ai_model = ai.2;
    app.settings.ai_workspace = ai.3;
    app.settings.ai_system = ai.4;
    app.settings.nickname = nickname;
}

pub fn request(app: &mut App, section: SettingsSection, icon_big: HICON, icon_small: HICON) {
    unsafe {
        if UI.is_null() {
            UI = Box::into_raw(Box::new(SettingsUi::blank()));
        }
        let ui = &mut *UI;
        APP = app as *mut App;
        // The settings window follows the system DPI only (times its own zoom):
        // the island's interface scale should not make the panel enormous.
        let dpi = (GetDpiForSystem() as f32 / 96.0).clamp(1.0, 2.6);
        let scale = dpi * fit_zoom(dpi);
        ui.ensure_renderer(scale);

        let mut fresh = false;
        if ui.hwnd.0.is_null() {
            let hinstance = register_class(icon_big, icon_small);
            let wpx = (W * scale).round() as i32;
            let hpx = (H * scale).round() as i32;
            let sw = GetSystemMetrics(SM_CXSCREEN);
            let sh = GetSystemMetrics(SM_CYSCREEN);
            let x = (sw - wpx) / 2;
            let y = (sh - hpx) / 2;
            if let Ok(hwnd) = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_APPWINDOW,
                w!("MellowBarSettings"),
                w!("MellowBar — Настройки"),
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
                ui.hwnd = hwnd;
                fresh = true;
            }
        }
        if ui.hwnd.0.is_null() {
            return;
        }
        // Taskbar buttons and Alt+Tab prefer the explicit window icons.
        let _ = SendMessageW(
            ui.hwnd,
            WM_SETICON,
            WPARAM(ICON_BIG as usize),
            LPARAM(icon_big.0 as isize),
        );
        let _ = SendMessageW(
            ui.hwnd,
            WM_SETICON,
            WPARAM(ICON_SMALL as usize),
            LPARAM(icon_small.0 as isize),
        );
        if !fresh {
            // Re-apply the scale-dependent size if the interface scale changed
            // between opens, keeping the window where the user left it.
            let mut rc = RECT::default();
            let _ = GetWindowRect(ui.hwnd, &mut rc);
            let _ = SetWindowPos(
                ui.hwnd,
                HWND(null_mut()),
                rc.left,
                rc.top,
                (W * scale).round() as i32,
                (H * scale).round() as i32,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            ui.renderer = None;
            ui.ensure_renderer(scale);
        }

        ui.open = true;
        ui.scaled = false;
        ui.closing = false;
        ui.section = Section::from_request(section);
        ui.scroll = 0.0;
        ui.scroll_target = 0.0;
        ui.max_scroll = 0.0;
        ui.search.clear();
        ui.search_sel = Sel::default();
        ui.search_active = false;
        ui.picker = None;
        ui.dragging = false;
        ui.press = None;
        ui.hover = None;
        ui.hotkey_recording = false;
        ui.preview_open = false;
        ui.preview_t = 0.0;
        ui.page_t = 1.0;
        ui.nav_y = -1.0;
        ui.nav_a = 1.0;
        ui.nav_target = -1.0;
        ui.nav_a_target = 1.0;
        ui.open_t = 0.0;
        ui.theme_t = ui.theme_target(app);
        ui.accent_cur = Color::rgb(app.settings.accent_color);
        ui.toggle_anims.clear();
        ui.slider_anims.clear();
        ui.seg_anims.clear();
        ui.backdrop_dirty = false;
        ui.backdrop_ok = false;
        ui.last_backdrop_rect = (i32::MIN, i32::MIN, 0, 0);
        ui.next_backdrop = Instant::now() + Duration::from_millis(16);
        ui.dirty = true;
        ui.last = Instant::now();
        ui.next_blink = Instant::now();

        // Capture while the HWND is still hidden, then show the finished frame.
        // The capture exclusion is applied as soon as the window is visible
        // and only while the frosted glass is actually on.
        ui.refresh_backdrop();
        ui.render(app);
        if glass_on(app) {
            ui.excluded = true;
            let _ = SetWindowDisplayAffinity(ui.hwnd, WDA_EXCLUDEFROMCAPTURE);
            if let Some(d) = ui.duplicator.as_mut() {
                d.drain();
            }
        } else {
            ui.excluded = false;
            ui.duplicator = None;
            let _ = SetWindowDisplayAffinity(ui.hwnd, WDA_NONE);
        }
        let _ = ShowWindow(ui.hwnd, SW_SHOW);
        let _ = SetForegroundWindow(ui.hwnd);
        let _ = SetFocus(ui.hwnd);
    }
}

pub fn tick(app: &mut App) {
    unsafe {
        if UI.is_null() {
            return;
        }
        let ui = &mut *UI;
        if !ui.open {
            return;
        }
        let now = Instant::now();
        ui.dt = now.duration_since(ui.last).as_secs_f32().clamp(0.0, 0.1);
        ui.last = now;

        // ---- window intro / outro --------------------------------------
        let target = if ui.closing { 0.0 } else { 1.0 };
        if (ui.open_t - target).abs() > 0.0005 {
            let tau = if target > ui.open_t { 0.135 } else { 0.10 };
            let k = 1.0 - (-ui.dt / tau).exp();
            ui.open_t += (target - ui.open_t) * k;
            if (target - ui.open_t).abs() < 0.003 {
                ui.open_t = target;
            }
            ui.dirty = true;
        } else {
            ui.open_t = target;
        }
        if ui.closing && ui.open_t <= 0.004 {
            // The fade finished: hide the HWND and release the island.
            ui.open = false;
            ui.closing = false;
            if !ui.hwnd.0.is_null() {
                let _ = ShowWindow(ui.hwnd, SW_HIDE);
            }
            ui.picker = None;
            ui.search.clear();
            ui.search_sel = Sel::default();
            ui.search_active = false;
            ui.dragging = false;
            ui.dragging_text = None;
            ui.press = None;
            ui.preview_open = false;
            app.dialog_open = false;
            app.unfocus_ai();
            app.dirty = true;
            ui.dirty = false;
            return;
        }

        // ---- palette: theme and accent cross-fade -----------------------
        let theme_target = ui.theme_target(app);
        if (ui.theme_t - theme_target).abs() > 0.0005 {
            let k = 1.0 - (-ui.dt / 0.22).exp();
            ui.theme_t += (theme_target - ui.theme_t) * k;
            if (theme_target - ui.theme_t).abs() < 0.003 {
                ui.theme_t = theme_target;
            }
            ui.dirty = true;
        } else {
            ui.theme_t = theme_target;
        }
        let accent_target = Color::rgb(app.settings.accent_color);
        let ad = (ui.accent_cur.r - accent_target.r)
            .abs()
            .max((ui.accent_cur.g - accent_target.g).abs())
            .max((ui.accent_cur.b - accent_target.b).abs());
        if ad > 0.002 {
            let k = 1.0 - (-ui.dt / 0.18).exp();
            ui.accent_cur = mix(ui.accent_cur, accent_target, k);
            if (ui.accent_cur.r - accent_target.r)
                .abs()
                .max((ui.accent_cur.g - accent_target.g).abs())
                .max((ui.accent_cur.b - accent_target.b).abs())
                < 0.002
            {
                ui.accent_cur = accent_target;
            }
            ui.dirty = true;
        } else {
            ui.accent_cur = accent_target;
        }

        // ---- page cross-fade -------------------------------------------
        if ui.page_t < 1.0 {
            ui.page_t = (ui.page_t + ui.dt / 0.17).min(1.0);
            ui.dirty = true;
        }
        // Switches, sliders, segmented pills and the nav highlight.
        ui.advance_anims();

        // ---- desktop capture behind the window --------------------------
        // The window is hidden from screen capture only while its frosted
        // glass is visible, so captures see the desktop underneath instead of
        // the window itself; without blur (or at 100 % density) it is a normal
        // capture participant again.
        let want_excl = glass_on(app) && !ui.closing;
        if want_excl != ui.excluded && !ui.hwnd.0.is_null() {
            ui.excluded = want_excl;
            let aff = if want_excl { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE };
            let _ = SetWindowDisplayAffinity(ui.hwnd, aff);
            if want_excl {
                // Drop any frame composed before the exclusion applied.
                if let Some(d) = ui.duplicator.as_mut() {
                    d.drain();
                }
            } else {
                ui.duplicator = None;
            }
        }
        if ui.backdrop_dirty && !ui.closing {
            ui.refresh_backdrop();
            ui.dirty = true;
        }
        let diff = ui.scroll_target - ui.scroll;
        if diff.abs() > 0.4 {
            let k = 1.0 - (-ui.dt / 0.07).exp();
            ui.scroll += diff * k;
            ui.dirty = true;
        } else if diff != 0.0 {
            ui.scroll = ui.scroll_target;
            ui.dirty = true;
        }
        ui.scroll = ui.scroll.clamp(0.0, ui.max_scroll);

        // Opening and closing the island from rest was much quicker than the
        // real pill. Run a fixed-duration tween (slightly slower to open than
        // to close) and ease it in and out so it feels deliberate.
        let target = if ui.preview_open { 1.0 } else { 0.0 };
        if (ui.preview_t - target).abs() > 0.0005 {
            let dur = if target > ui.preview_t { 0.52 } else { 0.42 };
            let step = ui.dt / dur;
            if ui.preview_t < target {
                ui.preview_t = (ui.preview_t + step).min(target);
            } else {
                ui.preview_t = (ui.preview_t - step).max(target);
            }
            ui.dirty = true;
        } else {
            ui.preview_t = target;
        }

        if now >= ui.next_blink {
            ui.next_blink = now + Duration::from_millis(110);
            if ui.search_active || app.ai_focus.is_some() {
                ui.dirty = true;
            }
        }
        if matches!(app.update_state, State::Checking | State::Installing) {
            ui.dirty = true;
        }
        // Video-rate frosted glass, same cadence as the island: poll the DXGI
        // duplicator about every 16 ms, but only redraw when a new desktop
        // frame actually arrived. A static desktop costs only the cheap poll;
        // dragging falls back to GDI so the glass follows the moving window.
        if glass_on(app) && !ui.closing && now >= ui.next_backdrop {
            let started = Instant::now();
            if ui.refresh_backdrop() {
                ui.dirty = true;
            }
            let period = if ui.duplicator.is_some() { 13 } else { 40 };
            ui.next_backdrop = started + Duration::from_millis(period);
        }
        if ui.dirty {
            let started = Instant::now();
            ui.render(app);
            // Keep animations smooth without pegging a core: the software
            // renderer is paced to roughly 90 fps. While the backdrop is
            // refreshing at display rate, the capture timer paces frames.
            if !(glass_on(app) && !ui.closing) {
                let budget = Duration::from_millis(11);
                if let Some(rest) = budget.checked_sub(started.elapsed()) {
                    std::thread::sleep(rest);
                }
            }
        }
    }
}

/// How long the main loop may sleep before the settings window wants to poll
/// the desktop for a new backdrop frame.
pub fn wake_hint() -> Option<Duration> {
    unsafe {
        if UI.is_null() || APP.is_null() {
            return None;
        }
        let ui = &*UI;
        if !ui.open || ui.closing {
            return None;
        }
        let app = &*APP;
        if !glass_on(app) {
            return None;
        }
        Some(ui.next_backdrop.saturating_duration_since(Instant::now()))
    }
}

pub fn destroy() {
    unsafe {
        if UI.is_null() {
            return;
        }
        let ui = Box::from_raw(UI);
        UI = null_mut();
        APP = null_mut();
        if !ui.hwnd.0.is_null() {
            let _ = DestroyWindow(ui.hwnd);
        }
    }
}

unsafe fn pointer(l: LPARAM, scale: f32) -> (f32, f32) {
    let x = (l.0 as i32 & 0xFFFF) as i16 as f32 / scale;
    let y = ((l.0 >> 16) as i32 & 0xFFFF) as i16 as f32 / scale;
    (x, y)
}

fn clickable(hit: Option<Hit>) -> bool {
    !matches!(hit, None)
}

impl SettingsUi {
    fn begin_text(&mut self, app: &mut App, field: AiField, x: f32, y: f32) {
        self.search_active = false;
        if app.ai_focus != Some(field) {
            app.unfocus_ai();
            app.ai_focus = Some(field);
            app.ai_edit = Sel::at(ai_text(app, field).chars().count());
            app.ai_scroll_x = 0.0;
            app.ai_scroll_y = 0.0;
        }
        self.pending_text = Some((field, x, y, false));
        self.dragging_text = Some(field);
        self.dirty = true;
    }

    fn focus_search(&mut self, app: &mut App, x: f32) {
        app.unfocus_ai();
        self.search_active = true;
        self.pending_search = Some((x, 0.0, false));
        self.search_sel = Sel::at(self.search.chars().count());
        self.dirty = true;
    }

    fn search_changed(&mut self) {
        self.scroll = 0.0;
        self.scroll_target = 0.0;
        self.dirty = true;
    }

    fn mouse_down(&mut self, app: &mut App, hwnd: HWND, x: f32, y: f32) {
        if self.hotkey_recording {
            self.hotkey_recording = false;
            self.dirty = true;
        }
        if y < HEADER_H && !self.hit_rect(Hit::Close).map(|r| r.contains(x, y)).unwrap_or(false) {
            self.dragging = true;
            self.search_active = false;
            app.unfocus_ai();
            unsafe {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let mut rc = RECT::default();
                let _ = GetWindowRect(hwnd, &mut rc);
                self.drag_off = (pt.x - rc.left, pt.y - rc.top);
                let _ = SetCapture(hwnd);
            }
            self.dirty = true;
            return;
        }

        if self.picker.is_some() {
            if let Some(hit) = self.find(x, y) {
                match hit {
                    Hit::Pick(i) => {
                        if let Some(list) = &self.picker {
                            if let Some(name) = list.get(i).cloned() {
                                if let Some(pos) = app
                                    .settings
                                    .excluded_apps
                                    .iter()
                                    .position(|p| p.eq_ignore_ascii_case(&name))
                                {
                                    app.settings.excluded_apps.remove(pos);
                                } else {
                                    app.settings.excluded_apps.push(name);
                                    app.settings.excluded_apps.sort();
                                }
                                app.save();
                            }
                        }
                    }
                    Hit::PickDone => self.picker = None,
                    Hit::Scroll => {
                        self.scroll_grab = Some(y - self.hit_rect(Hit::Scroll).map(|r| r.y).unwrap_or(y));
                        let _ = unsafe { SetCapture(hwnd) };
                    }
                    _ => {}
                }
                self.dirty = true;
            }
            return;
        }

        let Some(hit) = self.find(x, y) else {
            self.search_active = false;
            app.unfocus_ai();
            self.dirty = true;
            return;
        };
        match hit {
            Hit::Search => self.focus_search(app, x),
            Hit::Text(field) => {
                self.begin_text(app, field, x, y);
                let _ = unsafe { SetCapture(hwnd) };
            }
            Hit::Slider(slider) => {
                self.press = Some(hit);
                self.set_slider(app, slider, x);
                let _ = unsafe { SetCapture(hwnd) };
            }
            Hit::Scroll => {
                self.press = Some(hit);
                let top = self.hit_rect(Hit::Scroll).map(|r| r.y).unwrap_or(CONTENT_TOP);
                self.scroll_grab = Some(y - top);
                let _ = unsafe { SetCapture(hwnd) };
                self.drag_scroll(y);
            }
            _ => {
                self.press = Some(hit);
                self.search_active = false;
            }
        }
        self.dirty = true;
    }

    fn mouse_move(&mut self, app: &mut App, hwnd: HWND, x: f32, y: f32) {
        if self.dragging {
            unsafe {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let _ = SetWindowPos(
                    hwnd,
                    HWND(null_mut()),
                    pt.x - self.drag_off.0,
                    pt.y - self.drag_off.1,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            return;
        }
        let hover = if self.picker.is_some() {
            self.find(x, y)
        } else {
            self.find(x, y)
        };
        if hover != self.hover {
            self.hover = hover;
            self.dirty = true;
        }
        if let Some(Hit::Slider(slider)) = self.press {
            self.set_slider(app, slider, x);
        }
        if matches!(self.press, Some(Hit::Scroll)) {
            self.drag_scroll(y);
        }
        if let Some(field) = self.dragging_text {
            self.pending_text = Some((field, x, y, true));
            self.dirty = true;
        }
    }

    fn mouse_up(&mut self, app: &mut App, hwnd: HWND, x: f32, y: f32) {
        let was_dragging = self.dragging;
        self.dragging = false;
        let hit = self.find(x, y);
        let pressed = self.press.take();
        if let Some(pressed) = pressed {
            match pressed {
                Hit::Slider(slider) => {
                    self.commit_slider(app, slider);
                }
                Hit::Scroll => {
                    self.scroll_grab = None;
                    self.scroll_target = self.scroll;
                }
                _ if Some(pressed) == hit => {
                    self.activate(app, hwnd, pressed, x, y);
                }
                _ => {}
            }
        }
        if self.dragging_text.take().is_some() {
            app.save();
            app.pending_caret = None;
        }
        unsafe {
            if GetCapture() == hwnd {
                let _ = ReleaseCapture();
            }
        }
        if !was_dragging {
            self.dirty = true;
        } else {
            // The window moved over a different wallpaper.
            self.backdrop_dirty = true;
        }
    }

    fn drag_scroll(&mut self, y: f32) {
        if self.max_scroll <= 0.0 {
            return;
        }
        let track = self
            .hit_rect(Hit::Scroll)
            .unwrap_or(Rect::new(CONTENT_X + CONTENT_W + 12.0, CONTENT_TOP, 5.0, CONTENT_H));
        let thumb = self.scroll_thumb_h(track.h);
        let grab = self.scroll_grab.unwrap_or(thumb / 2.0);
        let f = ((y - track.y - grab) / (track.h - thumb).max(1.0)).clamp(0.0, 1.0);
        self.scroll_target = f * self.max_scroll;
        self.scroll = self.scroll_target;
        self.dirty = true;
    }

    fn scroll_thumb_h(&self, track_h: f32) -> f32 {
        if self.max_scroll <= 0.0 {
            return track_h;
        }
        let visible = CONTENT_H / (CONTENT_H + self.max_scroll);
        (track_h * visible).clamp(42.0, track_h)
    }

    fn wheel(&mut self, app: &mut App, delta: i32, x: f32, y: f32) {
        if self.picker.is_some() {
            self.picker_scroll = (self.picker_scroll - delta as f32 / 120.0 * 52.0)
                .clamp(0.0, self.picker_max);
            self.dirty = true;
            return;
        }
        if let Some((_, _rect, true)) = self
            .text_hits
            .iter()
            .find(|(_, r, multi)| *multi && r.contains(x, y))
        {
            if app.ai_focus.is_some() {
                app.ai_scroll_y = (app.ai_scroll_y - delta as f32 / 120.0 * 46.0)
                    .clamp(0.0, app.ai_scroll_max.max(0.0));
                self.dirty = true;
                return;
            }
        }
        if self.max_scroll > 0.0 {
            self.scroll_target =
                (self.scroll_target - delta as f32 / 120.0 * 64.0).clamp(0.0, self.max_scroll);
            self.dirty = true;
        }
    }

    fn char(&mut self, app: &mut App, ch: u32) {
        if self.search_active {
            match ch {
                8 => {
                    let (a, b) = self.search_sel.range();
                    if a < b {
                        replace_chars(&mut self.search, a, b, "");
                    } else if a > 0 {
                        replace_chars(&mut self.search, a - 1, a, "");
                        self.search_sel = Sel::at(a - 1);
                    }
                    self.search_changed();
                }
                13 => {
                    if let Some(section) = first_result(&self.search) {
                        self.set_section(section);
                        self.search.clear();
                        self.search_sel = Sel::default();
                    }
                    self.search_active = false;
                    self.search_changed();
                }
                27 => {
                    self.search.clear();
                    self.search_sel = Sel::default();
                    self.search_active = false;
                    self.search_changed();
                }
                0..=31 => {}
                _ => {
                    if let Some(c) = char::from_u32(ch) {
                        if !c.is_control() {
                            let (a, b) = self.search_sel.range();
                            let mut one = [0u8; 4];
                            let piece = c.encode_utf8(&mut one);
                            let caret = a + piece.chars().count();
                            replace_chars(&mut self.search, a, b, piece);
                            self.search_sel = Sel::at(caret);
                            self.search_changed();
                        }
                    }
                }
            }
            return;
        }
        if app.ai_focus.is_some() && app.on_ai_char(ch) {
            self.dirty = true;
        }
    }

    fn key(&mut self, app: &mut App, key: u16, ctrl: bool, shift: bool) {
        if self.hotkey_recording {
            if key == 0x1B {
                self.hotkey_recording = false;
                self.dirty = true;
                return;
            }
            // Ignore standalone modifier presses; wait for the actual key.
            if matches!(key, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C) {
                return;
            }
            let down = |vk: i32| unsafe { GetKeyState(vk) < 0 };
            let c = ctrl || down(0x11);
            let a = down(0x12);
            let s = shift || down(0x10);
            let w = down(0x5B) || down(0x5C);
            if let Some(combo) = quick::hotkey_from_key(key, c, a, s, w) {
                app.settings.quick_hotkey = combo;
                app.save();
                self.hotkey_recording = false;
                self.dirty = true;
            }
            return;
        }
        const VK_ESCAPE: u16 = 0x1B;
        const VK_RETURN: u16 = 0x0D;
        const VK_LEFT: u16 = 0x25;
        const VK_RIGHT: u16 = 0x27;
        const VK_HOME: u16 = 0x24;
        const VK_END: u16 = 0x23;
        const VK_BACK: u16 = 0x08;
        const VK_DELETE: u16 = 0x2E;

        if self.picker.is_some() {
            if key == VK_ESCAPE || key == VK_RETURN {
                self.picker = None;
                self.dirty = true;
            }
            return;
        }

        if ctrl && (key == 0x46 || key == 0x4B) {
            self.focus_search(app, CONTENT_X);
            return;
        }

        if self.search_active {
            let len = self.search.chars().count();
            match key {
                VK_ESCAPE => {
                    if self.search.is_empty() {
                        self.search_active = false;
                    } else {
                        self.search.clear();
                        self.search_sel = Sel::default();
                        self.search_changed();
                    }
                }
                VK_LEFT => {
                    let (a, b) = self.search_sel.range();
                    let p = if !shift && a < b {
                        a
                    } else {
                        self.search_sel.caret.saturating_sub(1)
                    };
                    self.search_sel.place(p, shift);
                    self.dirty = true;
                }
                VK_RIGHT => {
                    let (a, b) = self.search_sel.range();
                    let p = if !shift && a < b {
                        b
                    } else {
                        (self.search_sel.caret + 1).min(len)
                    };
                    self.search_sel.place(p, shift);
                    self.dirty = true;
                }
                VK_HOME => {
                    self.search_sel.place(0, shift);
                    self.dirty = true;
                }
                VK_END => {
                    self.search_sel.place(len, shift);
                    self.dirty = true;
                }
                VK_BACK => {
                    let (a, b) = self.search_sel.range();
                    if a < b {
                        replace_chars(&mut self.search, a, b, "");
                        self.search_sel = Sel::at(a);
                    } else if a > 0 {
                        replace_chars(&mut self.search, a - 1, a, "");
                        self.search_sel = Sel::at(a - 1);
                    }
                    self.search_changed();
                }
                VK_DELETE => {
                    let (a, b) = self.search_sel.range();
                    if a < b {
                        replace_chars(&mut self.search, a, b, "");
                    } else if a < len {
                        replace_chars(&mut self.search, a, a + 1, "");
                    }
                    self.search_sel = Sel::at(a);
                    self.search_changed();
                }
                0x41 if ctrl => {
                    self.search_sel.select_all(len);
                    self.dirty = true;
                }
                0x43 if ctrl => {
                    let (a, b) = self.search_sel.range();
                    if a < b {
                        let text = slice_chars(&self.search, a, b);
                        system::write_clipboard_text(app.hwnd, &text);
                    }
                }
                0x56 if ctrl => {
                    if let Some(text) = system::read_clipboard_text(app.hwnd) {
                        let clean: String = text
                            .chars()
                            .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
                            .filter(|c| !c.is_control())
                            .collect();
                        let (a, b) = self.search_sel.range();
                        let n = clean.chars().count();
                        replace_chars(&mut self.search, a, b, &clean);
                        self.search_sel = Sel::at(a + n);
                        self.search_changed();
                    }
                }
                VK_RETURN => {
                    if let Some(section) = first_result(&self.search) {
                        self.set_section(section);
                        self.search.clear();
                        self.search_sel = Sel::default();
                    }
                    self.search_active = false;
                    self.search_changed();
                }
                _ => {}
            }
            return;
        }

        if app.ai_focus.is_some() {
            if ctrl && key == 0x56 {
                if let Some(text) = system::read_clipboard_text(app.hwnd) {
                    app.paste_ai(&text);
                    self.dirty = true;
                }
                return;
            }
            if key == VK_ESCAPE {
                app.unfocus_ai();
                self.dirty = true;
                return;
            }
            if app.on_edit_key(key, ctrl, shift) {
                self.dirty = true;
            }
            return;
        }

        if key == VK_ESCAPE {
            self.close(app);
        }
    }

    fn set_slider(&mut self, app: &mut App, slider: Slider, x: f32) {
        let hit = Hit::Slider(slider);
        let Some(rect) = self.hit_rect(hit) else {
            return;
        };
        let f = ((x - rect.x) / rect.w.max(1.0)).clamp(0.0, 1.0);
        match slider {
            Slider::Scale => {
                let pct = (((80.0 + f * 120.0) / 5.0).round() * 5.0) as u32;
                app.settings.ui_scale = pct.clamp(80, 200);
            }
            Slider::Width => {
                let pct = (((100.0 + f * 60.0) / 2.0).round() * 2.0) as u32;
                app.settings.width = pct.clamp(100, 160);
            }
            Slider::Opacity => {
                let pct = (40.0 + f * 60.0).round() as u32;
                app.settings.opacity = pct.clamp(40, 100);
            }
            Slider::Eq => {
                let pct = (((20.0 + f * 180.0) / 5.0).round() * 5.0) as u32;
                app.settings.eq_gain = pct.clamp(20, 200);
            }
            Slider::OpenDelay => {
                let ms = ((f * 1000.0) / 50.0).round() as u32 * 50;
                app.settings.open_delay_ms = ms.min(1000);
            }
            Slider::CloseDelay => {
                let ms = ((f * 2000.0) / 50.0).round() as u32 * 50;
                app.settings.close_delay_ms = ms.min(2000);
            }
            Slider::WindowOpacity => {
                let old = app.settings.window_opacity;
                let pct = (55.0 + f * 45.0).round() as u32;
                let new = pct.clamp(55, 100);
                app.settings.window_opacity = new;
                // Crossing 100 % turns the frosted glass on or off, which also
                // toggles the capture exclusion; only then is a new capture
                // needed. Below 100 % the cached backdrop is reused and only
                // the veil opacity changes.
                if (old < 100) != (new < 100) {
                    self.backdrop_dirty = true;
                }
                self.dirty = true;
            }
        }
        app.dirty = true;
        self.dirty = true;
    }

    fn commit_slider(&mut self, app: &mut App, slider: Slider) {
        match slider {
            Slider::Scale => app.apply_ui_scale_pct(app.settings.ui_scale),
            Slider::Width => app.apply_width_pct(app.settings.width),
            Slider::Opacity => app.apply_opacity_pct(app.settings.opacity),
            Slider::Eq | Slider::OpenDelay | Slider::CloseDelay | Slider::WindowOpacity => app.save(),
        }
        self.dirty = true;
    }

    fn activate(&mut self, app: &mut App, hwnd: HWND, hit: Hit, x: f32, _y: f32) {
        match hit {
            Hit::Nav(section) => self.set_section(section),
            Hit::Close => self.close(app),
            Hit::Search => {
                if !self.search_active {
                    self.focus_search(app, x);
                }
            }
            Hit::Reset => self.reset_section(app),
            Hit::Preview(open) => {
                self.preview_open = open;
                self.dirty = true;
            }
            Hit::Shape(shape) => {
                app.settings.shape = shape;
                app.save();
                app.dirty = true;
            }
            Hit::Skin(skin) => {
                app.settings.skin = skin;
                if skin == IslandSkin::Liquid {
                    app.liquid = app::Liquid::default();
                    app.liquid.energy = 0.9;
                    app.liquid.squash = 0.03;
                    app.liquid.phase = 0.5;
                }
                app.save();
                app.dirty = true;
            }
            Hit::Theme(theme) => {
                app.settings.theme = theme;
                if theme == IslandTheme::Auto {
                    app.system_light = system::system_uses_light_theme();
                }
                app.save();
                app.dirty = true;
            }
            Hit::IslandColor(i) => {
                let choice = ISLAND_COLORS.get(i).copied().flatten();
                app.settings.island_color =
                    if choice.is_some() && app.settings.island_color == choice {
                        None
                    } else {
                        choice
                    };
                app.save();
                app.dirty = true;
            }
            Hit::Accent(i) => {
                if let Some(hex) = ACCENTS.get(i) {
                    app.settings.accent_color = *hex;
                    app.save();
                    app.dirty = true;
                }
            }
            Hit::Hue => {
                if let Some(rect) = self.hit_rect(Hit::Hue) {
                    let f = ((x - rect.x) / rect.w.max(1.0)).clamp(0.0, 1.0);
                    app.settings.accent_color =
                        Color::from_hsv(f * 360.0, 0.85, 1.0).to_hex();
                    app.save();
                    app.dirty = true;
                }
            }
            Hit::TimeFormat(format) => {
                app.settings.time_format = format;
                app.save();
                app.dirty = true;
            }
            Hit::Toggle(toggle) => {
                self.flip(app, toggle);
            }
            Hit::AiMode(mode) => {
                app.settings.ai_mode = mode;
                app.save();
            }
            // The field was already focused on mouse-down; re-focusing here
            // would move the caret back to the end of the line.
            Hit::Text(_) => {}
            Hit::Browser(i) => {
                if let Some(name) = system::BROWSER_PROCESSES.get(i) {
                    if let Some(pos) = app
                        .settings
                        .excluded_apps
                        .iter()
                        .position(|p| p.eq_ignore_ascii_case(name))
                    {
                        app.settings.excluded_apps.remove(pos);
                    } else {
                        app.settings.excluded_apps.push(name.to_string());
                        app.settings.excluded_apps.sort();
                    }
                    app.save();
                }
            }
            Hit::RemoveApp(i) => {
                if i < app.settings.excluded_apps.len() {
                    app.settings.excluded_apps.remove(i);
                    app.save();
                }
            }
            Hit::PickOpen => {
                self.picker = Some(system::open_window_apps());
                self.picker_scroll = 0.0;
                self.dirty = true;
            }
            Hit::QuickHotkey => {
                self.hotkey_recording = true;
                self.dirty = true;
            }
            Hit::PickFile => {
                if let Some(name) = system::pick_app_process(hwnd) {
                    if !app
                        .settings
                        .excluded_apps
                        .iter()
                        .any(|p| p.eq_ignore_ascii_case(&name))
                    {
                        app.settings.excluded_apps.push(name);
                        app.settings.excluded_apps.sort();
                        app.save();
                        app.dirty = true;
                    }
                }
            }
            Hit::Pick(_) => {}
            Hit::PickDone => {
                self.picker = None;
                self.dirty = true;
            }
            Hit::DockAdd => {
                if let Some(paths) = system::pick_shortcuts(hwnd) {
                    for path in paths {
                        if app.settings.dock.len() >= 9 {
                            break;
                        }
                        if !app
                            .settings
                            .dock
                            .iter()
                            .any(|p| p.eq_ignore_ascii_case(&path))
                        {
                            app.settings.dock.push(path);
                        }
                    }
                    app.save();
                }
                self.dirty = true;
            }
            Hit::DockRemove(i) => {
                if i < app.settings.dock.len() {
                    app.settings.dock.remove(i);
                    app.save();
                }
            }
            Hit::Tab(i) => {
                if let Some(tab) = Tab::TABS.get(i) {
                    app.toggle_tab(*tab);
                    app.save();
                    app.dirty = true;
                }
            }
            Hit::Welcome => {
                self.close(app);
                app.start_welcome();
            }
            Hit::Quit => {
                let armed = self
                    .quit_armed
                    .map(|t| Instant::now() < t)
                    .unwrap_or(false);
                if armed {
                    app.quit = true;
                } else {
                    self.quit_armed = Some(Instant::now() + Duration::from_secs(3));
                    self.dirty = true;
                }
            }
            Hit::UpdateNow => app.install_update(),
            Hit::UpdateCheck => app.check_updates(),
            Hit::UpdatePage => app.open_update_page(),
            Hit::Github => {
                app.pending_open = Some("https://github.com/fenamental/MellowBar".to_string());
            }
            Hit::Issues => {
                app.pending_open =
                    Some("https://github.com/fenamental/MellowBar/issues".to_string());
            }
            Hit::License => {
                app.pending_open =
                    Some("https://github.com/fenamental/MellowBar/blob/main/LICENSE".to_string());
            }
            Hit::OpenChat => {
                self.close(app);
                app.tab = Tab::Chat;
                app.set_expanded(true);
            }
            Hit::Result(i) => {
                if let Some(entry) = ENTRIES.get(i) {
                    self.set_section(entry.section);
                    self.search.clear();
                    self.search_sel = Sel::default();
                }
            }
            Hit::Slider(_) | Hit::Scroll => {}
        }
        self.dirty = true;
    }

    fn flip(&mut self, app: &mut App, toggle: Toggle) {
        match toggle {
            Toggle::Clock => app.settings.clock_in_island = !app.settings.clock_in_island,
            Toggle::Seconds => app.settings.clock_seconds = !app.settings.clock_seconds,
            Toggle::Battery => app.settings.battery_in_island = !app.settings.battery_in_island,
            Toggle::IdleDots => app.settings.hide_idle_dots = !app.settings.hide_idle_dots,
            Toggle::Autostart => {
                app.settings.autostart = !app.settings.autostart;
                system::set_autostart(app.settings.autostart);
            }
            Toggle::HideGames => app.settings.hide_in_games = !app.settings.hide_in_games,
            Toggle::HideForApps => app.settings.hide_for_apps = !app.settings.hide_for_apps,
            Toggle::Snow => app.settings.new_year_snow = !app.settings.new_year_snow,
            Toggle::Garland => app.settings.new_year_garland = !app.settings.new_year_garland,
            Toggle::Dock => app.settings.dock_enabled = !app.settings.dock_enabled,
            Toggle::Agent => app.settings.ai_agent = !app.settings.ai_agent,
            Toggle::Confirm => app.settings.ai_confirm = !app.settings.ai_confirm,
            Toggle::IslandBlur => app.settings.island_blur = !app.settings.island_blur,
            Toggle::WindowBlur => {
                app.settings.window_blur = !app.settings.window_blur;
                self.backdrop_dirty = true;
            }
            Toggle::QuickLauncher => app.settings.quick_launcher = !app.settings.quick_launcher,
        }
        app.save();
        app.dirty = true;
    }

    fn reset_section(&mut self, app: &mut App) {
        let defaults = system::Settings::default();
        match self.section {
            Section::Appearance => {
                app.settings.shape = defaults.shape;
                app.settings.skin = defaults.skin;
                app.settings.theme = defaults.theme;
                app.settings.island_color = defaults.island_color;
                app.settings.accent_color = defaults.accent_color;
                app.settings.eq_gain = defaults.eq_gain;
                app.settings.new_year_snow = true;
                app.settings.new_year_garland = true;
                app.settings.island_blur = defaults.island_blur;
                app.settings.window_blur = defaults.window_blur;
                app.settings.window_opacity = defaults.window_opacity;
                app.apply_opacity_pct(defaults.opacity);
                app.apply_width_pct(defaults.width);
                app.apply_ui_scale_pct(defaults.ui_scale);
                self.preview_open = false;
                self.backdrop_dirty = true;
            }
            Section::Widgets => {
                app.settings.clock_in_island = defaults.clock_in_island;
                app.settings.clock_seconds = defaults.clock_seconds;
                app.settings.time_format = defaults.time_format;
                app.settings.battery_in_island = defaults.battery_in_island;
                app.settings.hide_idle_dots = defaults.hide_idle_dots;
                app.settings.hidden_tabs = defaults.hidden_tabs;
                app.settings.dock_enabled = defaults.dock_enabled;
                app.settings.nickname = defaults.nickname;
            }
            _ => {}
        }
        app.save();
        app.dirty = true;
        self.toggle_anims.clear();
        self.dirty = true;
    }
}

fn ai_text<'a>(app: &'a App, field: AiField) -> &'a str {
    match field {
        AiField::Base => &app.settings.ai_base,
        AiField::Key => &app.settings.ai_key,
        AiField::Model => &app.settings.ai_model,
        AiField::Workspace => &app.settings.ai_workspace,
        AiField::System => &app.settings.ai_system,
        AiField::Nickname => &app.settings.nickname,
        AiField::DiscordId => &app.settings.discord_client_id,
    }
}

fn byte_at(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

fn replace_chars(s: &mut String, from: usize, to: usize, insert: &str) {
    let a = byte_at(s, from);
    let b = byte_at(s, to.max(from));
    s.replace_range(a..b, insert);
}

fn slice_chars(s: &str, from: usize, to: usize) -> String {
    s.chars().skip(from).take(to.saturating_sub(from)).collect()
}

fn matches_search(entry: &Entry, query: &str) -> bool {
    let q = query.trim().to_lowercase().replace('ё', "е");
    if q.is_empty() {
        return false;
    }
    let hay = format!("{} {}", entry.title, entry.keys)
        .to_lowercase()
        .replace('ё', "е");
    q.split_whitespace().all(|part| hay.contains(part))
}

fn results(query: &str) -> Vec<usize> {
    ENTRIES
        .iter()
        .enumerate()
        .filter(|(_, e)| matches_search(e, query))
        .map(|(i, _)| i)
        .collect()
}

fn first_result(query: &str) -> Option<Section> {
    results(query).first().map(|i| ENTRIES[*i].section)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if UI.is_null() || APP.is_null() {
        return DefWindowProcW(hwnd, msg, w, l);
    }
    let ui = &mut *UI;
    let app = &mut *APP;
    match msg {
        WM_PAINT => {
            let _ = windows::Win32::Graphics::Gdi::ValidateRect(hwnd, None);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_CLOSE => {
            ui.close(app);
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        WM_KILLFOCUS => {
            app.unfocus_ai();
            ui.search_active = false;
            ui.dragging = false;
            ui.dragging_text = None;
            ui.dirty = true;
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (w.0 & 0xFFFF) == 0 {
                app.unfocus_ai();
                ui.search_active = false;
                ui.dragging = false;
                ui.dragging_text = None;
                ui.dirty = true;
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let code = (l.0 & 0xFFFF) as u32;
            if code == HTCLIENT as u32 {
                let id = if clickable(ui.hover) { IDC_HAND } else { IDC_ARROW };
                let cur = LoadCursorW(None, id).unwrap_or_default();
                let _ = SetCursor(cur);
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, w, l)
        }
        WM_MOUSEMOVE => {
            let (x, y) = pointer(l, ui.scale);
            ui.mouse_move(app, hwnd, x, y);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = pointer(l, ui.scale);
            let _ = SetFocus(hwnd);
            ui.mouse_down(app, hwnd, x, y);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = pointer(l, ui.scale);
            ui.mouse_up(app, hwnd, x, y);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((w.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut pt = POINT {
                x: (l.0 as i32 & 0xFFFF) as i16 as i32,
                y: ((l.0 >> 16) as i32 & 0xFFFF) as i16 as i32,
            };
            let _ = ScreenToClient(hwnd, &mut pt);
            let x = pt.x as f32 / ui.scale;
            let y = pt.y as f32 / ui.scale;
            ui.wheel(app, delta, x, y);
            LRESULT(0)
        }
        WM_CHAR => {
            ui.char(app, w.0 as u32);
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let key = w.0 as u16;
            let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
            ui.key(app, key, ctrl, shift);
            LRESULT(0)
        }
        WM_SYSCHAR => LRESULT(0),
        WM_DPICHANGED => {
            let dpi = (w.0 & 0xFFFF) as f32;
            let factor = (dpi / 96.0).clamp(1.0, 2.6);
            let scale = factor * fit_zoom(factor);
            ui.scale = scale;
            ui.renderer = None;
            ui.ensure_renderer(scale);
            let suggested = &*(l.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                HWND(null_mut()),
                suggested.left,
                suggested.top,
                (W * scale).round() as i32,
                (H * scale).round() as i32,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            ui.dirty = true;
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

impl SettingsUi {
    /// Full uncached render, used by the snapshot generator.
    fn draw(&mut self, r: &mut Renderer, app: &mut App) {
        let p = palette_animated(self.accent_cur, self.theme_t);
        let veil = if app.settings.window_blur {
            app.settings.window_opacity as f32 / 100.0
        } else {
            1.0
        };
        self.frame(r, &p, self.backdrop_ok, veil);
        self.draw_controls(r, app, &p);
    }

    /// Everything drawn over the cached frame: header, sidebar, page, modal.
    fn draw_controls(&mut self, r: &mut Renderer, app: &mut App, p: &Pal) {
        self.hits.clear();
        self.text_hits.clear();
        self.title_bar(r, p, app);
        self.sidebar(r, p, app);

        let now = Instant::now();
        if let Some(until) = self.quit_armed {
            if now >= until {
                self.quit_armed = None;
            }
        }

        // The page body fades in after a nav click; the frame and the sidebar
        // stay put so the window never flashes.
        let pc = p.faded(0.12 + 0.88 * ease_out(self.page_t));

        // ---- content header -------------------------------------------------
        r.text(
            self.section.title(),
            CONTENT_X,
            104.0,
            CONTENT_W - 120.0,
            30.0,
            21.0,
            700,
            Align::Left,
            pc.text,
        );
        r.text(
            self.section.subtitle(),
            CONTENT_X,
            132.0,
            CONTENT_W - 120.0,
            20.0,
            10.2,
            450,
            Align::Left,
            pc.muted,
        );
        if matches!(self.section, Section::Appearance | Section::Widgets) {
            self.reset_button(r, &pc);
        }

        // ---- scrollable body ------------------------------------------------
        // A plain rectangular clip is enough here and avoids a layer.
        r.push_axis_clip(
            CONTENT_X - 8.0,
            CONTENT_TOP - 6.0,
            CONTENT_W + 30.0,
            CONTENT_H + 12.0,
        );
        let bottom = if !self.search.trim().is_empty() {
            self.search_view(r, &pc, app)
        } else {
            self.section_body(r, &pc, app)
        };
        r.pop_axis_clip();

        // `bottom` is in scrolled coordinates, so add the current scroll back
        // to get the full content height. Without it the maximum shrank as the
        // page scrolled and the lower half of long pages could never be shown.
        self.max_scroll = (bottom - CONTENT_TOP + self.scroll - CONTENT_H + 24.0).max(0.0);
        if self.scroll > self.max_scroll {
            self.scroll = self.max_scroll;
        }
        self.scroll_target = self.scroll_target.clamp(0.0, self.max_scroll);
        self.scrollbar(r, p);

        if self.picker.is_some() {
            // The modal owns the pointer: drop every hit that belongs to the
            // page behind it so nothing can be clicked through the veil.
            self.hits.clear();
            self.picker_view(r, p, app);
        }
    }

    fn frame(&self, r: &mut Renderer, p: &Pal, blur: bool, veil: f32) {
        // Soft layered shadow. A layered window has no DWM shadow, so the
        // card casts its own: a few offset rounded rects at low alpha.
        for i in (0..7).rev() {
            let grow = i as f32 * 2.4;
            let a = 0.026 * (1.0 - i as f32 / 8.0);
            r.fill_rrect(
                MARGIN - grow,
                MARGIN - grow + 9.0,
                CARD_W + grow * 2.0,
                CARD_H + grow * 2.0,
                20.0 + grow,
                Color::rgba(0x000000, if p.light { a * 1.6 } else { a }),
            );
        }
        // Frosted desktop first, then the deep dark veil on top. The veil
        // alpha is the "Прозрачность окна" setting, so the wallpaper stays
        // visible through a blurred, tinted glass instead of a flat panel.
        // Both fills are rounded rectangles drawn directly: no full-window
        // clip layer, which keeps software Direct2D fast on every frame.
        // The capture covers the whole window rect, so mapping it to the
        // whole rect keeps the wallpaper aligned with the desktop behind it.
        let frosted = blur
            && r.fill_backdrop_rrect(
                MARGIN,
                MARGIN,
                CARD_W,
                CARD_H,
                20.0,
                0.0,
                0.0,
                W,
                H,
                1.0,
            );
        let top = if frosted { p.bg0.with_a(veil) } else { p.bg0 };
        let bottom = if frosted { p.bg1.with_a(veil) } else { p.bg1 };
        r.fill_rrect_vgradient(
            MARGIN,
            MARGIN,
            CARD_W,
            CARD_H,
            20.0,
            &[(0.0, top), (1.0, bottom)],
        );
        // A glass highlight under the top edge gives the panel depth.
        r.fill_rrect_vgradient(
            MARGIN + 1.0,
            MARGIN + 1.0,
            CARD_W - 2.0,
            140.0,
            19.0,
            &[(0.0, p.ov(0.035)), (1.0, p.ov(0.0))],
        );
        // Sidebar: square at the top, rounded at the card's bottom-left corner.
        r.fill_rrect_corners(
            MARGIN,
            MARGIN + HEADER_H,
            SIDEBAR_W,
            CARD_H - HEADER_H,
            0.0,
            0.0,
            0.0,
            20.0,
            p.side,
        );
        r.stroke_rrect(
            MARGIN + 0.5,
            MARGIN + 0.5,
            CARD_W - 1.0,
            CARD_H - 1.0,
            19.5,
            1.0,
            p.line,
            false,
        );
        r.fill_rect(
            MARGIN + SIDEBAR_W,
            MARGIN + HEADER_H - 10.0,
            1.0,
            CARD_H - HEADER_H + 2.0,
            p.line,
        );
        r.fill_rect(
            MARGIN + 1.0,
            MARGIN + HEADER_H - 10.0,
            CARD_W - 2.0,
            1.0,
            p.line,
        );
    }

    fn title_bar(&mut self, r: &mut Renderer, p: &Pal, app: &App) {
        // Brand tile: the real logo on dark glass, so it stays readable on
        // both light and dark themes.
        let mx = MARGIN + 20.0;
        let my = MARGIN + 15.0;
        let tile = 38.0;
        r.fill_rrect_vgradient(
            mx,
            my,
            tile,
            tile,
            11.0,
            &[
                (0.0, Color::rgb(0x2C2C36)),
                (1.0, Color::rgb(0x101014)),
            ],
        );
        r.fill_rrect_vgradient(
            mx,
            my,
            tile,
            tile * 0.55,
            11.0,
            &[(0.0, Color::rgba(0xFFFFFF, 0.10)), (1.0, Color::rgba(0xFFFFFF, 0.0))],
        );
        r.stroke_rrect(
            mx + 0.5,
            my + 0.5,
            tile - 1.0,
            tile - 1.0,
            10.5,
            1.0,
            p.ov(0.12),
            false,
        );
        draw_logo(r, mx + 3.0, my + 3.0, tile - 6.0, tile - 6.0);

        let tx = mx + tile + 12.0;
        r.text(
            "MellowBar",
            tx,
            my + 8.0,
            220.0,
            22.0,
            15.5,
            700,
            Align::Left,
            p.text,
        );
        let vw = r.text_width("Настройки", 9.0, 600);
        let word_w = r.text_width("MellowBar", 15.5, 700);
        let pill_x = tx + word_w + 12.0;
        let pill_w = vw + 22.0;
        r.fill_rrect(
            pill_x,
            my + 10.0,
            pill_w,
            17.0,
            8.5,
            p.ov(0.06),
        );
        r.text(
            "Настройки",
            pill_x,
            my + 9.0,
            pill_w,
            18.0,
            9.0,
            600,
            Align::Center,
            p.muted,
        );

        // Close button.
        let cx = W - MARGIN - 28.0;
        let cy = MARGIN + 32.0;
        let close = Hit::Close;
        let hover = self.hover == Some(close);
        if hover {
            r.fill_circle(cx, cy, 15.0, Color::rgba(0xFF453A, 0.20));
        }
        r.icon_x(cx, cy, 11.0, if hover { p.text } else { p.muted }, 1.6);
        self.hit(close, Rect::new(cx - 17.0, cy - 17.0, 34.0, 34.0));

        // A hint that the whole header is a drag handle.
        let _ = app;
    }

    fn sidebar(&mut self, r: &mut Renderer, p: &Pal, app: &mut App) {
        // ---- search ---------------------------------------------------------
        let sx = MARGIN + 20.0;
        let sy = MARGIN + HEADER_H + 18.0;
        let sw = SIDEBAR_W - 40.0;
        let sh = 34.0;
        let search = Hit::Search;
        let focus = self.search_active;
        let hover = self.hover == Some(search);
        r.fill_rrect(
            sx,
            sy,
            sw,
            sh,
            10.0,
            if focus {
                p.ov(0.075)
            } else if hover {
                p.ov(0.055)
            } else {
                p.ov(0.04)
            },
        );
        r.stroke_rrect(
            sx + 0.5,
            sy + 0.5,
            sw - 1.0,
            sh - 1.0,
            9.5,
            1.0,
            if focus {
                p.accent.with_a(0.55)
            } else {
                p.line
            },
            false,
        );
        r.fill_circle(sx + 17.0, sy + 16.0, 5.0, Color::rgba(0x000000, 0.0));
        r.fill_circle(sx + 17.0, sy + 16.0, 5.0, p.dim);
        r.fill_circle(sx + 17.0, sy + 16.0, 3.2, p.bg0);
        r.line(sx + 21.0, sy + 20.0, sx + 25.0, sy + 24.0, 1.6, p.dim);

        let text_x = sx + 32.0;
        let text_w = sw - 44.0;
        let size = 10.6;
        let value = self.search.clone();
        let shown = if value.is_empty() {
            "Поиск настроек"
        } else {
            value.as_str()
        };
        let col = if value.is_empty() {
            p.dim
        } else {
            p.text
        };
        let cy = sy + sh / 2.0;
        let full_w = r.text_width(shown, size, 450);
        if let Some((mx, _my, extend)) = self.pending_search.take() {
            let local = (mx - text_x + self.search_scroll).clamp(0.0, full_w);
            let idx = r.text_index_at(shown, 10_000.0, size * 2.0, size, 450, false, local, size * 0.62);
            self.search_sel.place(idx, extend);
        }
        let len = value.chars().count();
        if self.search_active {
            self.search_sel.caret = self.search_sel.caret.min(len);
            self.search_sel.anchor = self.search_sel.anchor.min(len);
            let caret_px = r.text_caret_x(shown, size, 450, self.search_sel.caret.min(shown.chars().count()));
            if caret_px - self.search_scroll > text_w - 4.0 {
                self.search_scroll = caret_px - (text_w - 4.0);
            } else if caret_px < self.search_scroll {
                self.search_scroll = caret_px;
            }
        } else {
            self.search_scroll = 0.0;
        }
        self.search_scroll = self.search_scroll.clamp(0.0, (full_w - text_w + 6.0).max(0.0));

        r.push_axis_clip(text_x, sy + 2.0, text_w, sh - 4.0);
        if self.search_active && !value.is_empty() {
            let (a0, b0) = self.search_sel.range();
            for (rx, ry, rw, rh) in r.text_selection_rects(
                &value,
                10_000.0,
                size * 2.0,
                size,
                450,
                false,
                a0,
                b0,
            ) {
                r.fill_rrect(
                    text_x - self.search_scroll + rx,
                    sy + sh / 2.0 - size * 0.62 + ry,
                    rw.max(1.0),
                    rh.max(size),
                    2.0,
                    p.accent.with_a(0.26),
                );
            }
        }
        r.text(
            shown,
            text_x - self.search_scroll,
            cy - size * 0.62,
            full_w + 30.0,
            size * 1.5,
            size,
            450,
            Align::Left,
            col,
        );
        if self.search_active && (app.bars * 1.9).rem_euclid(1.0) < 0.55 {
            let caret = r.text_caret_x(shown, size, 450, self.search_sel.caret.min(shown.chars().count()));
            r.fill_rect(
                text_x - self.search_scroll + caret,
                cy - 8.0,
                1.5,
                16.0,
                p.accent,
            );
        }
        r.pop_axis_clip();
        self.hit(search, Rect::new(sx, sy, sw, sh));

        // ---- navigation -----------------------------------------------------
        let labels = ["ОСТРОВ", "ПРИЛОЖЕНИЕ", "СИСТЕМА"];
        let row_h = 35.0;
        let row_gap = 2.0;
        let nav_x = MARGIN + 14.0;
        let nav_w = SIDEBAR_W - 28.0;
        let mut rows: Vec<(Section, f32)> = Vec::new();
        let mut y = sy + sh + 22.0;
        for group in 0..3 {
            r.text(
                labels[group],
                MARGIN + 31.0,
                y,
                SIDEBAR_W - 50.0,
                14.0,
                8.8,
                700,
                Align::Left,
                p.dim,
            );
            y += 20.0;
            for section in Section::NAV.iter().filter(|s| s.group() == group) {
                rows.push((*section, y));
                y += row_h + row_gap;
            }
            y += 14.0;
        }

        // The selection pill glides between rows instead of jumping, and
        // fades out while the search field owns the page.
        let active = self
            .search
            .trim()
            .is_empty()
            .then(|| rows.iter().position(|(s, _)| *s == self.section))
            .flatten();
        let target_y = active.map(|i| rows[i].1).unwrap_or(-1.0);
        self.nav_target = target_y;
        self.nav_a_target = if target_y >= 0.0 { 1.0 } else { 0.0 };
        // First paint: put the pill straight on the active row instead of
        // sliding in from the top. Later moves are eased in `tick`.
        if target_y >= 0.0 && self.nav_y < 0.0 {
            self.nav_y = target_y;
        }
        if self.nav_y >= 0.0 && self.nav_a > 0.01 {
            r.fill_rrect(
                nav_x,
                self.nav_y,
                nav_w,
                row_h,
                9.0,
                p.accent.with_a(0.14 * self.nav_a),
            );
            r.fill_rrect(
                nav_x + 3.0,
                self.nav_y + 9.0,
                3.0,
                row_h - 18.0,
                1.5,
                p.accent.with_a(self.nav_a),
            );
        }

        for (section, row_y) in &rows {
            let hit = Hit::Nav(*section);
            let is_active = self.section == *section && self.search.trim().is_empty();
            let hover = self.hover == Some(hit) && !is_active;
            if hover {
                r.fill_rrect(nav_x, *row_y, nav_w, row_h, 9.0, p.ov(0.05));
            }
            let icon_col = if is_active { p.accent_text } else { p.muted };
            self.nav_icon(r, *section, nav_x + 22.0, *row_y + row_h / 2.0, icon_col);
            r.text(
                section.title(),
                nav_x + 42.0,
                *row_y + row_h / 2.0 - 6.5,
                nav_w - 62.0,
                20.0,
                11.6,
                if is_active { 600 } else { 550 },
                Align::Left,
                if is_active { p.text } else { p.muted },
            );
            self.hit(hit, Rect::new(nav_x, *row_y, nav_w, row_h));
        }


        // ---- footer ---------------------------------------------------------
        let fx = MARGIN + 18.0;
        let fw = SIDEBAR_W - 36.0;
        let fy = H - MARGIN - 78.0;
        r.fill_rrect(fx, fy, fw, 60.0, 12.0, p.ov(0.035));
        r.stroke_rrect(fx + 0.5, fy + 0.5, fw - 1.0, 59.0, 11.5, 1.0, p.line, false);
        r.fill_rrect(fx + 12.0, fy + 14.0, 32.0, 32.0, 10.0, Color::rgb(0x17171C));
        r.stroke_rrect(
            fx + 12.5,
            fy + 14.5,
            31.0,
            31.0,
            9.5,
            1.0,
            p.ov(0.12),
            false,
        );
        draw_logo(r, fx + 16.0, fy + 18.0, 24.0, 24.0);
        r.text(
            "MellowBar",
            fx + 52.0,
            fy + 17.0,
            100.0,
            16.0,
            10.6,
            650,
            Align::Left,
            p.text,
        );
        r.text(
            &format!("Версия {}", update::VERSION),
            fx + 52.0,
            fy + 33.0,
            120.0,
            15.0,
            9.0,
            450,
            Align::Left,
            p.dim,
        );
        let gh = Hit::Github;
        let ghx = fx + fw - 58.0;
        let hover = self.hover == Some(gh);
        r.fill_rrect(
            ghx,
            fy + 18.0,
            48.0,
            22.0,
            11.0,
            p.ov(if hover { 0.12 } else { 0.06 }),
        );
        r.text(
            "GitHub",
            ghx,
            fy + 24.5,
            48.0,
            15.0,
            8.8,
            600,
            Align::Center,
            if hover { p.text } else { p.muted },
        );
        self.hit(gh, Rect::new(ghx, fy + 18.0, 48.0, 22.0));
    }

    fn nav_icon(&self, r: &mut Renderer, section: Section, cx: f32, cy: f32, c: Color) {
        match section {
            Section::General => r.icon_gear(cx, cy, 15.0, c),
            Section::Appearance => {
                for i in 0..3 {
                    let y = cy - 5.0 + i as f32 * 5.0;
                    r.line(cx - 7.0, y, cx + 7.0, y, 1.5, c);
                    let kx = cx + [-3.0, 3.0, -1.0][i];
                    r.fill_circle(kx, y, 2.1, c);
                }
            }
            Section::Widgets => {
                for i in 0..4 {
                    let x = cx - 7.0 + (i % 2) as f32 * 8.0;
                    let y = cy - 7.0 + (i / 2) as f32 * 8.0;
                    r.fill_rrect(x, y, 6.0, 6.0, 1.6, c);
                }
            }
            Section::Apps => {
                r.stroke_rrect(cx - 7.5, cy - 6.0, 15.0, 13.0, 2.5, 1.3, c, false);
                r.line(cx - 4.0, cy - 6.0, cx - 4.0, cy - 8.0, 1.3, c);
                r.line(cx + 4.0, cy - 6.0, cx + 4.0, cy - 8.0, 1.3, c);
                r.line(cx - 4.0, cy + 7.0, cx - 4.0, cy + 9.0, 1.3, c);
                r.line(cx + 4.0, cy + 7.0, cx + 4.0, cy + 9.0, 1.3, c);
            }
            Section::Ai => {
                let g = r.path(|b| {
                    b.m(cx, cy - 8.5);
                    b.c(cx + 1.8, cy - 2.0, cx + 2.0, cy - 1.5, cx + 8.5, cy);
                    b.c(cx + 2.0, cy + 1.5, cx + 1.8, cy + 2.0, cx, cy + 8.5);
                    b.c(cx - 1.8, cy + 2.0, cx - 2.0, cy + 1.5, cx - 8.5, cy);
                    b.c(cx - 2.0, cy - 1.5, cx - 1.8, cy - 2.0, cx, cy - 8.5);
                    b.close();
                });
                if let Ok(g) = g {
                    r.fill_path(&g, c);
                }
                r.fill_circle(cx + 6.5, cy - 6.5, 2.2, c);
            }
            Section::Updates => r.icon_refresh(cx, cy, 15.0, c),
            Section::About => {
                r.stroke_rrect(cx - 8.0, cy - 8.0, 16.0, 16.0, 8.0, 1.4, c, false);
                r.text_cy("i", cx - 2.0, cy + 0.5, 4.0, 8.5, 700, Align::Center, c);
                r.fill_circle(cx, cy - 4.2, 1.2, c);
            }
        }
    }

    fn reset_button(&mut self, r: &mut Renderer, p: &Pal) {
        let hit = Hit::Reset;
        let hover = self.hover == Some(hit);
        let w = 104.0;
        let x = W - MARGIN - 24.0 - w;
        let y = 106.0;
        r.fill_rrect(
            x,
            y,
            w,
            28.0,
            14.0,
            p.ov(if hover { 0.11 } else { 0.055 }),
        );
        r.icon_refresh(x + 18.0, y + 14.0, 11.0, p.muted);
        r.text_cy(
            "Сбросить",
            x + 28.0,
            y + 14.0,
            w - 40.0,
            9.6,
            600,
            Align::Left,
            if hover { p.text } else { p.muted },
        );
        self.hit(hit, Rect::new(x, y, w, 28.0));
    }

    fn section_body(&mut self, r: &mut Renderer, p: &Pal, app: &mut App) -> f32 {
        let x = CONTENT_X;
        let w = CONTENT_W;
        let mut y = CONTENT_TOP - self.scroll;
        y = match self.section {
            Section::General => self.body_general(r, p, app, x, y, w),
            Section::Appearance => self.body_appearance(r, p, app, x, y, w),
            Section::Widgets => self.body_widgets(r, p, app, x, y, w),
            Section::Apps => self.body_apps(r, p, app, x, y, w),
            Section::Ai => self.body_ai(r, p, app, x, y, w),
            Section::Updates => self.body_updates(r, p, app, x, y, w),
            Section::About => self.body_about(r, p, app, x, y, w),
        };
        y
    }
}

fn mix(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    Color {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

/// Cubic ease-out for the window intro and the page cross-fade.
fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t) * (1.0 - t) * (1.0 - t)
}

/// Symmetric cubic ease: slow start, fast middle, soft landing.
fn ease_in_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        let u = -2.0 * t + 2.0;
        1.0 - u * u * u / 2.0
    }
}

/// Draw the full logo (mark, orbit and stars) inside a box, letterboxed to
/// keep its proportions. Uses the pre-scaled copy closest to the physical
/// target size so small tiles never look pixelated.
fn draw_logo(r: &mut Renderer, x: f32, y: f32, w: f32, h: f32) {
    let target_px = w.max(h) * r.scale();
    let (key, bytes) = if target_px <= 56.0 {
        (LOGO_64_KEY, LOGO_64)
    } else if target_px <= 110.0 {
        (LOGO_128_KEY, LOGO_128)
    } else if target_px <= 220.0 {
        (LOGO_256_KEY, LOGO_256)
    } else {
        (LOGO_512_KEY, LOGO_512)
    };
    r.ensure_avatar(key, Some(bytes));
    let (dw, dh) = if w / h > LOGO_ASPECT {
        (h * LOGO_ASPECT, h)
    } else {
        (w, w / LOGO_ASPECT)
    };
    r.draw_image(
        key,
        x + (w - dw) * 0.5,
        y + (h - dh) * 0.5,
        dw,
        dh,
        1.0,
    );
}

fn on_accent(accent: Color) -> Color {
    if luminance(accent.to_hex()) > 0.62 {
        Color::rgba(0x000000, 0.78)
    } else {
        Color::WHITE
    }
}

fn file_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string())
}

/// Friendly name for a browser process. The grid is too narrow for `.exe`.
fn browser_label(name: &str) -> &str {
    match name.trim_end_matches(".exe") {
        "chrome" => "Chrome",
        "msedge" => "Edge",
        "firefox" => "Firefox",
        "brave" => "Brave",
        "opera" => "Opera",
        "opera_gx" => "Opera GX",
        "vivaldi" => "Vivaldi",
        "arc" => "Arc",
        "librewolf" => "LibreWolf",
        "thorium" => "Thorium",
        "yandex" => "Яндекс",
        _ => name,
    }
}

fn tab_name(tab: Tab) -> &'static str {
    match tab {
        Tab::Music => "Музыка",
        Tab::Timer => "Таймер",
        Tab::Clip => "Буфер",
        Tab::Notes => "Заметки",
        Tab::Files => "Файлы",
        Tab::Metrics => "Метрики",
        Tab::Weather => "Погода",
        Tab::Chat => "Чат",
        Tab::Discord => "Discord",
        Tab::Settings => "Настройки",
    }
}

impl SettingsUi {
    // ---- primitives ---------------------------------------------------------

    fn panel(&self, r: &mut Renderer, p: &Pal, x: f32, y: f32, w: f32, h: f32) {
        r.fill_rrect(x, y, w, h, 15.0, p.card);
        r.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, 14.5, 1.0, p.line, false);
    }

    fn panel_head(
        &self,
        r: &mut Renderer,
        p: &Pal,
        x: f32,
        y: f32,
        w: f32,
        title: &str,
        hint: &str,
    ) -> f32 {
        r.text(title, x + 20.0, y + 15.0, w - 40.0, 22.0, 12.2, 650, Align::Left, p.text);
        if !hint.is_empty() {
            r.text(hint, x + 20.0, y + 36.0, w - 40.0, 17.0, 9.4, 450, Align::Left, p.muted);
        }
        y + 62.0
    }

    fn sep(&self, r: &mut Renderer, p: &Pal, x: f32, y: f32, w: f32) {
        r.fill_rect(x + 20.0, y, w - 40.0, 1.0, p.line);
    }

    fn toggle_row(
        &mut self,
        r: &mut Renderer,
        p: &Pal,
        x: f32,
        y: f32,
        w: f32,
        label: &str,
        desc: &str,
        toggle: Toggle,
        on: bool,
    ) -> f32 {
        let hit = Hit::Toggle(toggle);
        let hover = self.hover == Some(hit);
        if hover {
            r.fill_rrect(x + 8.0, y + 3.0, w - 16.0, 52.0, 10.0, p.ov(0.028));
        }
        r.text(label, x + 20.0, y + 11.0, w - 116.0, 20.0, 11.2, 550, Align::Left, p.text);
        if !desc.is_empty() {
            r.text(desc, x + 20.0, y + 30.0, w - 116.0, 17.0, 9.2, 450, Align::Left, p.dim);
        }
        let sw = 44.0;
        let sh = 24.0;
        let sx = x + w - 20.0 - sw;
        let sy = y + (58.0 - sh) / 2.0;
        let t = self.toggle_anim(hit, on);
        let track = mix(p.ov(0.12), p.accent, t);
        r.fill_rrect(sx, sy, sw, sh, sh / 2.0, track);
        r.stroke_rrect(
            sx + 0.5,
            sy + 0.5,
            sw - 1.0,
            sh - 1.0,
            sh / 2.0 - 0.5,
            1.0,
            if on { p.accent.with_a(0.35) } else { p.line },
            false,
        );
        let knob = 18.0;
        let kx = sx + 3.0 + t * (sw - knob - 6.0);
        r.fill_circle(
            kx + knob / 2.0,
            sy + sh / 2.0 + 1.0,
            knob / 2.0,
            Color::rgba(0x000000, 0.24),
        );
        r.fill_circle(kx + knob / 2.0, sy + sh / 2.0, knob / 2.0, Color::WHITE);
        self.hit_visible(hit, Rect::new(x + 8.0, y + 3.0, w - 16.0, 52.0));
        y + 58.0
    }

    fn slider_row(
        &mut self,
        r: &mut Renderer,
        p: &Pal,
        x: f32,
        y: f32,
        w: f32,
        label: &str,
        value: &str,
        slider: Slider,
        frac: f32,
    ) -> f32 {
        let hit = Hit::Slider(slider);
        let hover = self.hover == Some(hit);
        r.text(label, x + 20.0, y + 10.0, w - 160.0, 20.0, 11.2, 550, Align::Left, p.text);
        r.text(
            value,
            x + w - 120.0,
            y + 10.0,
            100.0,
            20.0,
            10.6,
            600,
            Align::Right,
            p.muted,
        );
        let tx = x + 20.0;
        let tw = w - 40.0;
        let ty = y + 43.0;
        r.fill_rrect(tx, ty - 2.0, tw, 4.0, 2.0, p.ov(0.10));
        let f = self.slider_anim(slider, frac).clamp(0.0, 1.0);
        r.fill_rrect(tx, ty - 2.0, (tw * f).max(4.0), 4.0, 2.0, p.accent);
        let kx = tx + tw * f;
        if hover {
            r.fill_circle(kx, ty, 9.0, p.accent.with_a(0.18));
        }
        // A soft shadow under the knob keeps it above the glass.
        r.fill_circle(kx, ty + 1.0, 7.0, Color::rgba(0x000000, 0.22));
        r.fill_circle(kx, ty, 6.5, Color::WHITE);
        r.fill_circle(kx, ty, 4.6, p.accent);
        self.hit_visible(hit, Rect::new(tx - 6.0, ty - 12.0, tw + 12.0, 24.0));
        y + 66.0
    }

    fn segment_row(
        &mut self,
        r: &mut Renderer,
        p: &Pal,
        x: f32,
        y: f32,
        w: f32,
        label: &str,
        control_w: f32,
        items: &[(&str, bool, Hit)],
    ) -> f32 {
        r.text(label, x + 20.0, y + 12.0, w - control_w - 56.0, 20.0, 11.2, 550, Align::Left, p.text);
        let bx = x + w - 20.0 - control_w;
        let by = y + 10.0;
        let bh = 30.0;
        r.fill_rrect(bx, by, control_w, bh, 9.0, p.ov(0.055));
        let n = items.len().max(1);
        let seg = (control_w - 6.0) / n as f32;
        // The selected pill slides between segments and the label colours
        // cross-fade with it, so switching never snaps.
        let key = items[0].2;
        let target = items
            .iter()
            .position(|(_, active, _)| *active)
            .map(|i| i as f32)
            .unwrap_or(0.0);
        let idx = self.seg_anim(key, target).clamp(0.0, (n - 1) as f32);
        let pill_x = bx + 3.0 + idx * seg;
        r.fill_rrect(pill_x, by + 3.0, seg - 2.0, bh - 6.0, 7.0, p.accent);
        for (i, (text, active, hit)) in items.iter().enumerate() {
            let sx = bx + 3.0 + i as f32 * seg;
            let sw = seg - 2.0;
            if self.hover == Some(*hit) && !*active {
                r.fill_rrect(sx, by + 3.0, sw, bh - 6.0, 7.0, p.ov(0.06));
            }
            let sel = (1.0 - (i as f32 - idx).abs()).clamp(0.0, 1.0);
            let col = mix(p.muted, on_accent(p.accent), sel);
            r.text(text, sx, by + 7.5, sw, 18.0, 9.8, 600, Align::Center, col);
            self.hit_visible(*hit, Rect::new(sx, by + 2.0, sw, bh - 4.0));
        }
        y + 54.0
    }

    fn swatch_row(
        &mut self,
        r: &mut Renderer,
        p: &Pal,
        x: f32,
        y: f32,
        w: f32,
        label: &str,
        colors: &[Option<u32>],
        current: Option<u32>,
        make: impl Fn(usize) -> Hit,
    ) -> f32 {
        r.text(label, x + 20.0, y + 10.0, w - 40.0, 18.0, 10.4, 550, Align::Left, p.muted);
        let d = 24.0;
        let gap = 9.0;
        let mut cx = x + 20.0;
        let cy = y + 44.0;
        for (i, c) in colors.iter().enumerate() {
            let hit = make(i);
            let selected = *c == current || (c.is_none() && current.is_none());
            if selected {
                r.fill_circle(cx + d / 2.0, cy, d / 2.0 + 3.0, p.accent.with_a(0.85));
            }
            match c {
                Some(hex) => {
                    r.fill_circle(cx + d / 2.0, cy, d / 2.0, Color::rgb(*hex));
                    r.fill_circle(cx + d / 2.0, cy, d / 2.0, Color::rgba(0x000000, 0.06));
                    // Inner rim keeps light swatches visible on the light theme.
                    r.stroke_rrect(
                        cx + 0.5,
                        cy - d / 2.0 + 0.5,
                        d - 1.0,
                        d - 1.0,
                        d / 2.0,
                        1.0,
                        Color::rgba(0x000000, 0.18),
                        false,
                    );
                }
                None => {
                    r.fill_circle(cx + d / 2.0, cy, d / 2.0, p.ov(0.10));
                    r.line(
                        cx + 6.0,
                        cy + 6.0,
                        cx + d - 6.0,
                        cy - 6.0,
                        1.5,
                        p.dim,
                    );
                    r.line(
                        cx + 6.0,
                        cy - 6.0,
                        cx + d - 6.0,
                        cy + 6.0,
                        1.5,
                        p.dim,
                    );
                }
            }
            if self.hover == Some(hit) {
                r.fill_circle(cx + d / 2.0, cy, d / 2.0 + 2.0, p.ov(0.08));
            }
            self.hit_visible(hit, Rect::new(cx - 2.0, cy - d / 2.0 - 2.0, d + 4.0, d + 4.0));
            cx += d + gap;
        }
        y + 64.0
    }

    fn hue_row(
        &mut self,
        r: &mut Renderer,
        p: &Pal,
        x: f32,
        y: f32,
        w: f32,
        current: u32,
    ) -> f32 {
        r.text("Свой оттенок", x + 20.0, y + 8.0, w - 40.0, 18.0, 10.4, 550, Align::Left, p.muted);
        let sx = x + 20.0;
        let sw = w - 40.0;
        let sy = y + 28.0;
        let sh = 14.0;
        r.push_round_clip(sx - 1.0, sy - 1.0, sw + 2.0, sh + 2.0, sh / 2.0, 1.0);
        let stops: Vec<(f32, Color)> = (0..=6)
            .map(|i| {
                let f = i as f32 / 6.0;
                (f, Color::from_hsv(f * 359.0, 0.85, 1.0))
            })
            .collect();
        r.fill_lgradient(sx, sy, sw, sh, sx, sy, sx + sw, sy, &stops);
        r.pop_round_clip();
        let (h, s, v) = Color::rgb(current).to_hsv();
        let f = if s > 0.15 && v > 0.2 { h / 360.0 } else { 0.09 };
        let kx = sx + sw * f;
        r.fill_circle(kx, sy + sh / 2.0, 8.0, Color::WHITE);
        r.fill_circle(kx, sy + sh / 2.0, 6.0, Color::rgb(current));
        self.hit_visible(Hit::Hue, Rect::new(sx - 4.0, sy - 8.0, sw + 8.0, sh + 16.0));
        y + 58.0
    }

    fn action_row(
        &mut self,
        r: &mut Renderer,
        p: &Pal,
        x: f32,
        y: f32,
        w: f32,
        label: &str,
        desc: &str,
        button: &str,
        hit: Hit,
        danger: bool,
    ) -> f32 {
        r.text(label, x + 20.0, y + 9.0, w - 190.0, 20.0, 11.2, 550, Align::Left, p.text);
        if !desc.is_empty() {
            r.text(desc, x + 20.0, y + 29.0, w - 190.0, 17.0, 9.2, 450, Align::Left, p.dim);
        }
        let bw = 144.0;
        let bx = x + w - 20.0 - bw;
        let by = y + (58.0 - 32.0) / 2.0;
        let hover = self.hover == Some(hit);
        let base = if danger {
            Color::rgba(0xFF453A, if hover { 0.26 } else { 0.16 })
        } else {
            p.ov(if hover { 0.13 } else { 0.075 })
        };
        r.fill_rrect(bx, by, bw, 32.0, 9.0, base);
        r.stroke_rrect(
            bx + 0.5,
            by + 0.5,
            bw - 1.0,
            31.0,
            8.5,
            1.0,
            if danger { Color::rgba(0xFF453A, 0.34) } else { p.line },
            false,
        );
        r.text(
            button,
            bx,
            by + 8.0,
            bw,
            18.0,
            9.8,
            600,
            Align::Center,
            if danger { Color::rgba(0xFF6B61, 1.0) } else { p.text },
        );
        self.hit_visible(hit, Rect::new(bx, by, bw, 32.0));
        y + 58.0
    }

    fn button(
        &mut self,
        r: &mut Renderer,
        p: &Pal,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        label: &str,
        hit: Hit,
        primary: bool,
    ) {
        let hover = self.hover == Some(hit);
        let (bg, fg) = if primary {
            (
                if hover { p.accent } else { p.accent.with_a(0.92) },
                on_accent(p.accent),
            )
        } else {
            (
                p.ov(if hover { 0.13 } else { 0.075 }),
                if hover { p.text } else { p.muted },
            )
        };
        r.fill_rrect(x, y, w, h, 9.0, bg);
        if !primary {
            r.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, 8.5, 1.0, p.line, false);
        }
        r.text_cy(label, x, y + h / 2.0, w, 10.0, 600, Align::Center, fg);
        self.hit_visible(hit, Rect::new(x, y, w, h));
    }

    // ---- text fields --------------------------------------------------------

    fn text_row(
        &mut self,
        r: &mut Renderer,
        p: &Pal,
        app: &mut App,
        x: f32,
        y: f32,
        w: f32,
        label: &str,
        hint: &str,
        placeholder: &str,
        field: AiField,
        secret: bool,
    ) -> f32 {
        let hit = Hit::Text(field);
        let focused = app.ai_focus == Some(field);
        let hover = self.hover == Some(hit);
        r.text(label, x + 20.0, y + 10.0, w - 40.0, 18.0, 10.4, 550, Align::Left, p.muted);
        if !hint.is_empty() {
            r.text(hint, x + w - 330.0, y + 11.0, 310.0, 17.0, 8.8, 450, Align::Right, p.dim);
        }
        let bx = x + 20.0;
        let bw = w - 40.0;
        let by = y + 30.0;
        let bh = 36.0;
        r.fill_rrect(
            bx,
            by,
            bw,
            bh,
            9.0,
            p.ov(if focused { 0.10 } else if hover { 0.075 } else { 0.05 }),
        );
        r.stroke_rrect(
            bx + 0.5,
            by + 0.5,
            bw - 1.0,
            bh - 1.0,
            8.5,
            1.0,
            if focused { p.accent.with_a(0.55) } else { p.line },
            false,
        );

        let value = ai_text(app, field).to_string();
        let masked = if secret && !focused && !value.is_empty() {
            "•".repeat(value.chars().count().min(30))
        } else {
            value.clone()
        };
        let shown = if masked.is_empty() { placeholder } else { masked.as_str() };
        let col = if value.is_empty() { p.dim } else { p.text };
        let size = 10.8;
        let weight = 500;
        let text_x = bx + 11.0;
        let text_w = bw - 22.0;
        let cy = by + bh / 2.0;
        let full_w = r.text_width(shown, size, weight);

        if focused {
            if let Some((f, mx, my, extend)) = self.pending_text {
                if f == field {
                    if extend {
                        let max_x = (full_w - text_w + 4.0).max(0.0);
                        if mx < text_x {
                            app.ai_scroll_x = (app.ai_scroll_x - (text_x - mx).min(36.0)).max(0.0);
                        } else if mx > text_x + text_w {
                            app.ai_scroll_x =
                                (app.ai_scroll_x + (mx - text_x - text_w).min(36.0)).min(max_x);
                        }
                    }
                    let local = (mx - text_x + app.ai_scroll_x).clamp(0.0, full_w.max(0.0));
                    let idx = r.text_index_at(
                        shown,
                        10_000.0,
                        size * 2.0,
                        size,
                        weight,
                        false,
                        local,
                        size * 0.62,
                    );
                    app.ai_edit.place(idx, extend);
                    self.pending_text = None;
                    let _ = my;
                }
            }
        }
        let len = shown.chars().count();
        let caret_px = if focused {
            app.ai_edit.caret = app.ai_edit.caret.min(len);
            app.ai_edit.anchor = app.ai_edit.anchor.min(len);
            r.text_caret_x(shown, size, weight, app.ai_edit.caret)
        } else {
            0.0
        };
        if focused {
            if caret_px - app.ai_scroll_x > text_w - 4.0 {
                app.ai_scroll_x = caret_px - (text_w - 4.0);
            } else if caret_px < app.ai_scroll_x {
                app.ai_scroll_x = caret_px;
            }
            app.ai_scroll_x = app.ai_scroll_x.clamp(0.0, (full_w - text_w + 6.0).max(0.0));
        } else {
            app.ai_scroll_x = 0.0;
        }

        r.push_round_clip(bx + 2.0, by + 2.0, bw - 4.0, bh - 4.0, 7.0, 1.0);
        if focused && !value.is_empty() {
            let (a0, b0) = app.ai_edit.range();
            for (rx, ry, rw, rh) in
                r.text_selection_rects(shown, 10_000.0, size * 2.0, size, weight, false, a0, b0)
            {
                r.fill_rrect(
                    text_x - app.ai_scroll_x + rx,
                    cy - size * 0.62 + ry,
                    rw.max(1.0),
                    rh.max(size),
                    2.0,
                    p.accent.with_a(0.26),
                );
            }
        }
        r.text(
            shown,
            text_x - app.ai_scroll_x,
            cy - size * 0.62,
            full_w + 30.0,
            size * 1.5,
            size,
            weight,
            Align::Left,
            col,
        );
        if focused && (app.bars * 1.9).rem_euclid(1.0) < 0.55 {
            r.fill_rect(
                text_x - app.ai_scroll_x + caret_px,
                cy - 8.0,
                1.5,
                16.0,
                p.accent,
            );
        }
        r.pop_round_clip();
        self.hit_visible(hit, Rect::new(bx, by, bw, bh));
        self.text_hits.push((field, Rect::new(bx, by, bw, bh), false));
        y + 76.0
    }

    fn text_area(
        &mut self,
        r: &mut Renderer,
        p: &Pal,
        app: &mut App,
        x: f32,
        y: f32,
        w: f32,
        label: &str,
        hint: &str,
        placeholder: &str,
        field: AiField,
    ) -> f32 {
        let hit = Hit::Text(field);
        let focused = app.ai_focus == Some(field);
        let hover = self.hover == Some(hit);
        r.text(label, x + 20.0, y + 10.0, w - 40.0, 18.0, 10.4, 550, Align::Left, p.muted);
        if !hint.is_empty() {
            r.text(hint, x + w - 300.0, y + 11.0, 280.0, 17.0, 8.8, 450, Align::Right, p.dim);
        }
        let bx = x + 20.0;
        let bw = w - 40.0;
        let by = y + 30.0;
        let bh = 108.0;
        r.fill_rrect(
            bx,
            by,
            bw,
            bh,
            10.0,
            p.ov(if focused { 0.10 } else if hover { 0.075 } else { 0.05 }),
        );
        r.stroke_rrect(
            bx + 0.5,
            by + 0.5,
            bw - 1.0,
            bh - 1.0,
            9.5,
            1.0,
            if focused { p.accent.with_a(0.55) } else { p.line },
            false,
        );

        let value = ai_text(app, field).to_string();
        let shown = if value.is_empty() { placeholder } else { value.as_str() };
        let col = if value.is_empty() { p.dim } else { p.text };
        let size = 10.8;
        let weight = 500;
        let text_x = bx + 11.0;
        let text_w = bw - 24.0;
        let pad_y = 8.0;
        let inner_h = bh - pad_y * 2.0;
        let (measured_h, _) = r.text_block_metrics(shown, text_w, size, weight);
        let max_scroll = (measured_h - inner_h).max(0.0);
        let scroll_y;

        if focused {
            if let Some((f, mx, my, extend)) = self.pending_text {
                if f == field {
                    if extend {
                        if my < by + pad_y {
                            app.ai_scroll_y =
                                (app.ai_scroll_y - ((by + pad_y - my) * 0.7).min(30.0)).max(0.0);
                        } else if my > by + bh - pad_y {
                            app.ai_scroll_y = (app.ai_scroll_y
                                + ((my - (by + bh - pad_y)) * 0.7).min(30.0))
                            .min(max_scroll);
                        }
                    }
                    let local_x = (mx - text_x).clamp(0.0, text_w - 1.0);
                    let local_y =
                        (my - (by + pad_y) + app.ai_scroll_y).clamp(0.0, measured_h.max(0.0));
                    let idx = r.text_index_at(
                        shown, text_w, 20_000.0, size, weight, true, local_x, local_y,
                    );
                    app.ai_edit.place(idx, extend);
                    self.pending_text = None;
                }
            }
            let len = value.chars().count();
            app.ai_edit.caret = app.ai_edit.caret.min(len);
            app.ai_edit.anchor = app.ai_edit.anchor.min(len);
            let (cx, cyy) = r.text_caret_pos(
                shown,
                text_w,
                20_000.0,
                size,
                weight,
                true,
                app.ai_edit.caret,
            );
            if cyy + size * 1.5 > app.ai_scroll_y + inner_h {
                app.ai_scroll_y = cyy + size * 1.5 - inner_h;
            } else if cyy < app.ai_scroll_y {
                app.ai_scroll_y = cyy;
            }
            app.ai_scroll_y = app.ai_scroll_y.clamp(0.0, max_scroll);
            scroll_y = app.ai_scroll_y;
            app.ai_scroll_max = max_scroll;
            r.push_round_clip(bx + 2.0, by + 2.0, bw - 4.0, bh - 4.0, 8.0, 1.0);
            let (a0, b0) = app.ai_edit.range();
            for (rx, ry, rw, rh) in r.text_selection_rects(
                shown,
                text_w,
                20_000.0,
                size,
                weight,
                true,
                a0,
                b0,
            ) {
                r.fill_rrect(
                    text_x + rx,
                    by + pad_y + ry - scroll_y,
                    rw.max(1.0),
                    rh.max(size),
                    2.0,
                    p.accent.with_a(0.26),
                );
            }
            r.text_wrap(
                shown,
                text_x,
                by + pad_y - scroll_y,
                text_w,
                20_000.0,
                size,
                weight,
                Align::Left,
                col,
            );
            if (app.bars * 1.9).rem_euclid(1.0) < 0.55 {
                r.fill_rect(
                    text_x + cx,
                    by + pad_y + cyy - scroll_y + 1.0,
                    1.6,
                    size * 1.5,
                    p.accent,
                );
            }
            r.pop_round_clip();
            if max_scroll > 0.5 {
                let track_h = inner_h;
                let thumb = (track_h * inner_h / measured_h.max(1.0)).clamp(26.0, track_h);
                let ty = by + pad_y + (track_h - thumb) * (scroll_y / max_scroll);
                r.fill_rrect(bx + bw - 7.0, by + pad_y, 3.0, track_h, 1.5, p.ov(0.04));
                r.fill_rrect(bx + bw - 7.0, ty, 3.0, thumb, 1.5, p.ov(0.18));
            }
        } else {
            r.push_round_clip(bx + 2.0, by + 2.0, bw - 4.0, bh - 4.0, 8.0, 1.0);
            r.text_wrap(
                shown,
                text_x,
                by + pad_y,
                text_w,
                20_000.0,
                size,
                weight,
                Align::Left,
                col,
            );
            r.pop_round_clip();
        }
        self.hit_visible(hit, Rect::new(bx, by, bw, bh));
        self.text_hits.push((field, Rect::new(bx, by, bw, bh), true));
        y + 30.0 + bh + 12.0
    }

}

impl SettingsUi {
    /// A live render of the real island on a small desktop stage. The island is
    /// drawn by `ui::draw` itself, so the preview uses the same skin, colours,
    /// translucency and controls as the thing on screen instead of a mock-up.
    fn preview_panel(&mut self, r: &mut Renderer, p: &Pal, app: &mut App, x: f32, y: f32, w: f32) -> f32 {
        let h = 316.0;
        self.panel(r, p, x, y, w, h);
        r.text("Превью", x + 20.0, y + 15.0, 220.0, 22.0, 12.2, 650, Align::Left, p.text);
        r.text(
            "Живой остров с текущими настройками",
            x + 20.0,
            y + 36.0,
            360.0,
            17.0,
            9.4,
            450,
            Align::Left,
            p.muted,
        );

        // Closed / open switch.
        let cw = 158.0;
        let cx = x + w - 20.0 - cw;
        let cy = y + 14.0;
        let ch = 28.0;
        r.fill_rrect(cx, cy, cw, ch, 8.0, p.ov(0.05));
        for (i, (label, open)) in [("Покой", false), ("Открыть", true)].iter().enumerate() {
            let hit = Hit::Preview(*open);
            let active = self.preview_open == *open;
            let sx = cx + 3.0 + i as f32 * (cw - 6.0) / 2.0;
            let sw = (cw - 6.0) / 2.0 - 2.0;
            if active {
                r.fill_rrect(sx, cy + 3.0, sw, ch - 6.0, 6.5, p.accent);
            } else if self.hover == Some(hit) {
                r.fill_rrect(sx, cy + 3.0, sw, ch - 6.0, 6.5, p.ov(0.06));
            }
            r.text(
                label,
                sx,
                cy + 7.0,
                sw,
                17.0,
                9.6,
                600,
                Align::Center,
                if active { on_accent(p.accent) } else { p.muted },
            );
            self.hit_visible(hit, Rect::new(sx, cy + 2.0, sw, ch - 4.0));
        }

        // ---- desktop stage --------------------------------------------------
        let sx = x + 16.0;
        let sy = y + 58.0;
        let sw = w - 32.0;
        let sh = 236.0;
        // Rounded stage painted as a rounded gradient, then plain rectangular
        // clipping for the lights and the island: no layer is needed, and the
        // lights are kept clear of the rounded corners.
        r.fill_rrect_vgradient(
            sx,
            sy,
            sw,
            sh,
            13.0,
            &[
                (0.0, Color::rgb(0x2C2C2F)),
                (0.55, Color::rgb(0x202022)),
                (1.0, Color::rgb(0x151517)),
            ],
        );
        r.push_axis_clip(sx, sy, sw, sh);
        // Soft neutral desktop lights, so the frosted island has something to blur.
        r.fill_ellipse(
            sx + sw * 0.24,
            sy + sh * 0.36,
            sw * 0.20,
            sh * 0.40,
            Color::rgba(0xFFFFFF, 0.055),
        );
        r.fill_ellipse(
            sx + sw * 0.82,
            sy + sh * 0.74,
            sw * 0.16,
            sh * 0.30,
            Color::rgba(0xB4B4BC, 0.05),
        );
        r.fill_ellipse(
            sx + sw * 0.56,
            sy + sh * 0.92,
            sw * 0.30,
            sh * 0.26,
            Color::rgba(0xFFFFFF, 0.03),
        );
        // A dim faux window makes the island read as a desktop overlay.
        let wx = sx + sw * 0.055;
        let wy = sy + sh * 0.56;
        let ww = sw * 0.36;
        let wh = sh * 0.40;
        r.fill_rrect(wx, wy, ww, wh, 8.0, Color::rgba(0xFFFFFF, 0.055));
        r.fill_rrect(wx, wy, ww, 18.0, 8.0, Color::rgba(0xFFFFFF, 0.04));
        for i in 0..3 {
            r.fill_circle(
                wx + 10.0 + i as f32 * 7.0,
                wy + 9.0,
                2.2,
                Color::rgba(0xFFFFFF, 0.18),
            );
        }
        r.fill_rrect(wx + 12.0, wy + 28.0, ww * 0.50, 4.0, 2.0, Color::rgba(0xFFFFFF, 0.16));
        r.fill_rrect(wx + 12.0, wy + 40.0, ww * 0.72, 4.0, 2.0, Color::rgba(0xFFFFFF, 0.09));
        r.fill_rrect(wx + 12.0, wy + 52.0, ww * 0.40, 4.0, 2.0, Color::rgba(0xFFFFFF, 0.07));

        // ---- the real island ------------------------------------------------
        let saved_t = app.t;
        let saved_c = app.c;
        let saved_tab = app.tab;
        let saved_panel_h = app.panel_h;
        let saved_welcome = app.welcome_active;
        let saved_toast = app.toast_a;
        let saved_shape_t = app.shape_t;
        let saved_skin_t = app.skin_t;
        let saved_hits = std::mem::take(&mut app.hits);
        let saved_mix = std::mem::take(&mut app.mixer_sliders);
        let e = ease_in_out(self.preview_t);
        app.tab = Tab::Music;
        app.panel_h = app::MUSIC_PANEL_H;
        app.welcome_active = false;
        app.toast_a = 0.0;
        app.t = e;
        app.c = e;
        // Mirror the selected shape and skin at once instead of inheriting the
        // live island's morph, which may still be in flight when this frame is
        // drawn.
        app.shape_t = if app.settings.shape == IslandShape::Notch { 1.0 } else { 0.0 };
        app.skin_t = if app.settings.skin == IslandSkin::Liquid { 1.0 } else { 0.0 };

        // The island belongs to the top edge of the screen, like the real one:
        // a capsule keeps its small top gap, a notch sits flush with the edge,
        // and an expanded panel grows downwards from the same line.
        let (ix, iy, iw, ih, _) = app.panel_geom();
        let k = ((sw - 44.0) / iw.max(1.0))
            .min((sh - 12.0 - iy) / ih.max(1.0))
            .min(1.45)
            .max(0.1);
        let ox = sx + (sw - iw * k) / 2.0 - ix * k;
        let oy = sy;

        r.set_backdrop_enabled(false);
        r.push_transform(ox, oy, k);
        ui::draw(r, app);
        r.pop_transform();
        r.set_backdrop_enabled(true);
        app.t = saved_t;
        app.c = saved_c;
        app.tab = saved_tab;
        app.panel_h = saved_panel_h;
        app.welcome_active = saved_welcome;
        app.toast_a = saved_toast;
        app.shape_t = saved_shape_t;
        app.skin_t = saved_skin_t;
        app.hits = saved_hits;
        app.mixer_sliders = saved_mix;

        r.pop_axis_clip();
        r.stroke_rrect(sx + 0.5, sy + 0.5, sw - 1.0, sh - 1.0, 12.5, 1.0, p.line, false);
        y + h + GAP
    }

    fn body_general(&mut self, r: &mut Renderer, p: &Pal, app: &mut App, x: f32, mut y: f32, w: f32) -> f32 {
        // ---- behaviour ------------------------------------------------------
        let h = 62.0 + 66.0 * 2.0 + 58.0 * 2.0 + 10.0;
        self.panel(r, p, x, y, w, h);
        let mut cy = self.panel_head(
            r,
            p,
            x,
            y,
            w,
            "Поведение",
            "Как остров реагирует на курсор, игры и запуск системы.",
        );
        self.sep(r, p, x, cy, w);
        let open_frac = app.settings.open_delay_ms as f32 / 1000.0;
        cy = self.slider_row(
            r,
            p,
            x,
            cy,
            w,
            "Задержка открытия",
            &format!("{} мс", app.settings.open_delay_ms),
            Slider::OpenDelay,
            open_frac,
        );
        self.sep(r, p, x, cy, w);
        let close_frac = app.settings.close_delay_ms as f32 / 2000.0;
        cy = self.slider_row(
            r,
            p,
            x,
            cy,
            w,
            "Задержка закрытия",
            &format!("{} мс", app.settings.close_delay_ms),
            Slider::CloseDelay,
            close_frac,
        );
        self.sep(r, p, x, cy, w);
        cy = self.toggle_row(
            r,
            p,
            x,
            cy,
            w,
            "Скрывать в играх",
            "Уходить за край экрана, когда открыто полноэкранное приложение.",
            Toggle::HideGames,
            app.settings.hide_in_games,
        );
        self.sep(r, p, x, cy, w);
        let _ = self.toggle_row(
            r,
            p,
            x,
            cy,
            w,
            "Запускать с Windows",
            "Добавить MellowBar в автозагрузку текущего пользователя.",
            Toggle::Autostart,
            app.settings.autostart,
        );
        y += h + GAP;

        // ---- quick launcher ------------------------------------------------
        let hq = 62.0 + 58.0 + 58.0 + 10.0;
        self.panel(r, p, x, y, w, hq);
        let mut cy = self.panel_head(
            r,
            p,
            x,
            y,
            w,
            "Быстрый запуск",
            "Палитра поиска по приложениям, файлам и командам — как Spotlight / Everything.",
        );
        self.sep(r, p, x, cy, w);
        cy = self.toggle_row(
            r,
            p,
            x,
            cy,
            w,
            "Включить быстрый запуск",
            "Открывать палитру по горячей клавише в любом приложении.",
            Toggle::QuickLauncher,
            app.settings.quick_launcher,
        );
        self.sep(r, p, x, cy, w);
        let hit = Hit::QuickHotkey;
        let hover = self.hover == Some(hit);
        r.text(
            "Горячая клавиша",
            x + 20.0,
            cy + 11.0,
            w - 200.0,
            20.0,
            11.2,
            550,
            Align::Left,
            p.text,
        );
        let desc = if self.hotkey_recording {
            "Нажмите новое сочетание… Esc — отмена"
        } else {
            "Нажмите на кнопку и введите сочетание клавиш."
        };
        r.text(
            desc,
            x + 20.0,
            cy + 30.0,
            w - 200.0,
            17.0,
            9.2,
            450,
            Align::Left,
            p.dim,
        );
        let bw = 150.0;
        let bx = x + w - 20.0 - bw;
        let by = cy + (58.0 - 34.0) / 2.0;
        let rec = self.hotkey_recording;
        r.fill_rrect(
            bx,
            by,
            bw,
            34.0,
            9.0,
            if rec {
                p.accent.with_a(0.24)
            } else if hover {
                p.ov(0.13)
            } else {
                p.ov(0.07)
            },
        );
        r.stroke_rrect(
            bx + 0.5,
            by + 0.5,
            bw - 1.0,
            33.0,
            8.5,
            1.0,
            if rec { p.accent.with_a(0.7) } else { p.line },
            false,
        );
        let label = if rec {
            "Нажмите…".to_string()
        } else {
            quick::pretty_hotkey(&app.settings.quick_hotkey)
        };
        r.text(
            &label,
            bx,
            by + 8.5,
            bw,
            18.0,
            9.8,
            600,
            Align::Center,
            if rec || hover { p.text } else { p.muted },
        );
        self.hit_visible(hit, Rect::new(bx, by, bw, 34.0));
        y += hq + GAP;

        // ---- system actions -------------------------------------------------
        let h2 = 62.0 + 58.0 * 2.0 + 10.0;
        self.panel(r, p, x, y, w, h2);
        let mut cy = self.panel_head(
            r,
            p,
            x,
            y,
            w,
            "Система",
            "Приветствие и завершение работы приложения.",
        );
        self.sep(r, p, x, cy, w);
        cy = self.action_row(
            r,
            p,
            x,
            cy,
            w,
            "Приветствие",
            "Показать карточку знакомства ещё раз.",
            "Показать",
            Hit::Welcome,
            false,
        );
        self.sep(r, p, x, cy, w);
        let armed = self
            .quit_armed
            .map(|t| Instant::now() < t)
            .unwrap_or(false);
        let _ = self.action_row(
            r,
            p,
            x,
            cy,
            w,
            "Выход",
            "Закрыть MellowBar. Все настройки уже сохранены.",
            if armed { "Точно выйти?" } else { "Выйти" },
            Hit::Quit,
            true,
        );
        y + h2 + GAP
    }

    fn body_appearance(
        &mut self,
        r: &mut Renderer,
        p: &Pal,
        app: &mut App,
        x: f32,
        mut y: f32,
        w: f32,
    ) -> f32 {
        y = self.preview_panel(r, p, app, x, y, w);

        // ---- shape, skin, theme --------------------------------------------
        let h = 62.0 + 54.0 * 3.0 + 10.0;
        self.panel(r, p, x, y, w, h);
        let mut cy = self.panel_head(
            r,
            p,
            x,
            y,
            w,
            "Форма и скин",
            "Геометрия тела и то, как оно двигается.",
        );
        self.sep(r, p, x, cy, w);
        cy = self.segment_row(
            r,
            p,
            x,
            cy,
            w,
            "Форма",
            220.0,
            &[
                (
                    "Капсула",
                    app.settings.shape == IslandShape::Capsule,
                    Hit::Shape(IslandShape::Capsule),
                ),
                (
                    "Вырез",
                    app.settings.shape == IslandShape::Notch,
                    Hit::Shape(IslandShape::Notch),
                ),
            ],
        );
        self.sep(r, p, x, cy, w);
        cy = self.segment_row(
            r,
            p,
            x,
            cy,
            w,
            "Скин",
            220.0,
            &[
                (
                    "Статичный",
                    app.settings.skin == IslandSkin::Static,
                    Hit::Skin(IslandSkin::Static),
                ),
                (
                    "Желе",
                    app.settings.skin == IslandSkin::Liquid,
                    Hit::Skin(IslandSkin::Liquid),
                ),
            ],
        );
        self.sep(r, p, x, cy, w);
        let _ = self.segment_row(
            r,
            p,
            x,
            cy,
            w,
            "Тема",
            300.0,
            &[
                (
                    "Тёмная",
                    app.settings.theme == IslandTheme::Dark,
                    Hit::Theme(IslandTheme::Dark),
                ),
                (
                    "Светлая",
                    app.settings.theme == IslandTheme::Light,
                    Hit::Theme(IslandTheme::Light),
                ),
                (
                    "Системная",
                    app.settings.theme == IslandTheme::Auto,
                    Hit::Theme(IslandTheme::Auto),
                ),
            ],
        );
        y += h + GAP;

        // ---- colours --------------------------------------------------------
        let h = 62.0 + 64.0 + 64.0 + 58.0 + 10.0;
        self.panel(r, p, x, y, w, h);
        let mut cy = self.panel_head(
            r,
            p,
            x,
            y,
            w,
            "Цвета",
            "Фон острова, акцент кнопок и свой оттенок.",
        );
        self.sep(r, p, x, cy, w);
        cy = self.swatch_row(
            r,
            p,
            x,
            cy,
            w,
            "Цвет острова",
            &ISLAND_COLORS,
            app.settings.island_color,
            Hit::IslandColor,
        );
        self.sep(r, p, x, cy, w);
        let accent_choices: Vec<Option<u32>> = ACCENTS.iter().map(|c| Some(*c)).collect();
        cy = self.swatch_row(
            r,
            p,
            x,
            cy,
            w,
            "Акцентный цвет",
            &accent_choices,
            Some(app.settings.accent_color),
            Hit::Accent,
        );
        self.sep(r, p, x, cy, w);
        let _ = self.hue_row(r, p, x, cy, w, app.settings.accent_color);
        y += h + GAP;

        // ---- sizes ----------------------------------------------------------
        let h = 62.0 + 66.0 * 4.0 + 10.0;
        self.panel(r, p, x, y, w, h);
        let mut cy = self.panel_head(
            r,
            p,
            x,
            y,
            w,
            "Размеры",
            "Масштаб, ширина и эквалайзер. Прозрачность — экспериментальная функция.",
        );
        self.sep(r, p, x, cy, w);
        cy = self.slider_row(
            r,
            p,
            x,
            cy,
            w,
            "Прозрачность (экспериментально)",
            &format!("{} %", app.settings.opacity),
            Slider::Opacity,
            (app.settings.opacity as f32 - 40.0) / 60.0,
        );
        self.sep(r, p, x, cy, w);
        cy = self.slider_row(
            r,
            p,
            x,
            cy,
            w,
            "Размер интерфейса",
            &format!("{} %", app.settings.ui_scale),
            Slider::Scale,
            (app.settings.ui_scale as f32 - 80.0) / 120.0,
        );
        self.sep(r, p, x, cy, w);
        cy = self.slider_row(
            r,
            p,
            x,
            cy,
            w,
            "Ширина острова",
            &format!("{} %", app.settings.width),
            Slider::Width,
            (app.settings.width as f32 - 100.0) / 60.0,
        );
        self.sep(r, p, x, cy, w);
        let _ = self.slider_row(
            r,
            p,
            x,
            cy,
            w,
            "Эквалайзер",
            &format!("{} %", app.settings.eq_gain),
            Slider::Eq,
            (app.settings.eq_gain as f32 - 20.0) / 180.0,
        );
        y += h + GAP;

        // ---- glass ----------------------------------------------------------
        let h = 62.0 + 58.0 * 2.0 + 66.0 + 10.0;
        self.panel(r, p, x, y, w, h);
        let mut cy = self.panel_head(
            r,
            p,
            x,
            y,
            w,
            "Стекло (экспериментально)",
            "Экспериментальная функция: размытие рабочего стола под островом и под этим окном.",
        );
        self.sep(r, p, x, cy, w);
        cy = self.toggle_row(
            r,
            p,
            x,
            cy,
            w,
            "Размытие острова",
            "Мягко размывать обои под полупрозрачным островом.",
            Toggle::IslandBlur,
            app.settings.island_blur,
        );
        self.sep(r, p, x, cy, w);
        cy = self.toggle_row(
            r,
            p,
            x,
            cy,
            w,
            "Размытие окна",
            "Глубокий матовый фон настроек вместо плоской панели.",
            Toggle::WindowBlur,
            app.settings.window_blur,
        );
        self.sep(r, p, x, cy, w);
        // Density only means something while the glass is frosted; without the
        // blur the panel is deliberately solid, so the row is dimmed.
        let density_p = if app.settings.window_blur { *p } else { p.faded(0.45) };
        let density = if app.settings.window_blur {
            format!("{} %", app.settings.window_opacity)
        } else {
            "Выкл.".to_string()
        };
        let _ = self.slider_row(
            r,
            &density_p,
            x,
            cy,
            w,
            "Плотность окна",
            &density,
            Slider::WindowOpacity,
            (app.settings.window_opacity as f32 - 55.0) / 45.0,
        );
        y += h + GAP;

        // ---- holiday --------------------------------------------------------
        let h = 62.0 + 58.0 * 2.0 + 10.0;
        self.panel(r, p, x, y, w, h);
        let mut cy = self.panel_head(
            r,
            p,
            x,
            y,
            w,
            "Новый год",
            "Праздничное оформление раскрытого острова.",
        );
        self.sep(r, p, x, cy, w);
        cy = self.toggle_row(
            r,
            p,
            x,
            cy,
            w,
            "Снег",
            "Медленные снежинки внутри панели.",
            Toggle::Snow,
            app.settings.new_year_snow,
        );
        self.sep(r, p, x, cy, w);
        let _ = self.toggle_row(
            r,
            p,
            x,
            cy,
            w,
            "Гирлянда",
            "Цветные огоньки по краю острова.",
            Toggle::Garland,
            app.settings.new_year_garland,
        );
        y + h + GAP
    }
}

impl SettingsUi {
    fn body_widgets(&mut self, r: &mut Renderer, p: &Pal, app: &mut App, x: f32, mut y: f32, w: f32) -> f32 {
        // ---- collapsed island ----------------------------------------------
        let h = 62.0 + 58.0 * 4.0 + 10.0;
        self.panel(r, p, x, y, w, h);
        let mut cy = self.panel_head(
            r,
            p,
            x,
            y,
            w,
            "Свёрнутый остров",
            "Что видно в капсуле, когда панель закрыта.",
        );
        self.sep(r, p, x, cy, w);
        cy = self.toggle_row(
            r,
            p,
            x,
            cy,
            w,
            "Часы",
            "Показывать время, когда ничего не играет.",
            Toggle::Clock,
            app.settings.clock_in_island,
        );
        self.sep(r, p, x, cy, w);
        cy = self.toggle_row(
            r,
            p,
            x,
            cy,
            w,
            "Секунды в часах",
            "Обновлять время каждую секунду.",
            Toggle::Seconds,
            app.settings.clock_seconds,
        );
        self.sep(r, p, x, cy, w);
        cy = self.toggle_row(
            r,
            p,
            x,
            cy,
            w,
            "Заряд батареи",
            "Показывать процент на ноутбуках рядом с часами.",
            Toggle::Battery,
            app.settings.battery_in_island,
        );
        self.sep(r, p, x, cy, w);
        let _ = self.toggle_row(
            r,
            p,
            x,
            cy,
            w,
            "Скрывать точки приватности",
            "Прятать индикаторы микрофона и камеры, пока остров не тронут.",
            Toggle::IdleDots,
            app.settings.hide_idle_dots,
        );
        y += h + GAP;

        // ---- time format ----------------------------------------------------
        let h = 62.0 + 54.0 + 10.0;
        self.panel(r, p, x, y, w, h);
        let cy = self.panel_head(
            r,
            p,
            x,
            y,
            w,
            "Время",
            "Формат часов во всём интерфейсе.",
        );
        self.sep(r, p, x, cy, w);
        let _ = self.segment_row(
            r,
            p,
            x,
            cy,
            w,
            "Формат",
            300.0,
            &[
                (
                    "Системный",
                    app.settings.time_format == TimeFormat::Auto,
                    Hit::TimeFormat(TimeFormat::Auto),
                ),
                (
                    "24 часа",
                    app.settings.time_format == TimeFormat::TwentyFour,
                    Hit::TimeFormat(TimeFormat::TwentyFour),
                ),
                (
                    "12 часов",
                    app.settings.time_format == TimeFormat::Twelve,
                    Hit::TimeFormat(TimeFormat::Twelve),
                ),
            ],
        );
        y += h + GAP;

        // ---- island tabs ----------------------------------------------------
        let rows = Tab::TABS.len().div_ceil(3);
        let h = 62.0 + 8.0 + rows as f32 * 38.0 + (rows.saturating_sub(1)) as f32 * 8.0 + 10.0;
        self.panel(r, p, x, y, w, h);
        let mut cy = self.panel_head(
            r,
            p,
            x,
            y,
            w,
            "Страницы острова",
            "Выключенные вкладки исчезают из верхней панели. Настройки остаются всегда.",
        );
        self.sep(r, p, x, cy, w);
        cy += 8.0;
        let cols = 3.0;
        let gap = 8.0;
        let cw = (w - 40.0 - gap * (cols - 1.0)) / cols;
        for (i, tab) in Tab::TABS.iter().enumerate() {
            let col = i % 3;
            let row = i / 3;
            let bx = x + 20.0 + col as f32 * (cw + gap);
            let by = cy + row as f32 * (38.0 + gap);
            let hidden = tab.is_hidden(app.settings.hidden_tabs);
            let hit = Hit::Tab(i);
            let hover = self.hover == Some(hit);
            r.fill_rrect(
                bx,
                by,
                cw,
                38.0,
                9.0,
                if hidden {
                    p.ov(0.03)
                } else if hover {
                    p.accent.with_a(0.12)
                } else {
                    p.accent.with_a(0.075)
                },
            );
            r.stroke_rrect(
                bx + 0.5,
                by + 0.5,
                cw - 1.0,
                37.0,
                8.5,
                1.0,
                if hidden { p.line } else { p.accent.with_a(0.28) },
                false,
            );
            let dot_x = bx + 17.0;
            let dot_y = by + 19.0;
            if hidden {
                r.stroke_rrect(dot_x - 7.0, dot_y - 7.0, 14.0, 14.0, 4.0, 1.2, p.dim, false);
            } else {
                r.fill_rrect(dot_x - 7.0, dot_y - 7.0, 14.0, 14.0, 4.0, p.accent);
                r.icon_check(dot_x, dot_y, 8.0, on_accent(p.accent), 1.8);
            }
            r.text(
                tab_name(*tab),
                bx + 31.0,
                by + 10.0,
                cw - 40.0,
                18.0,
                9.8,
                550,
                Align::Left,
                if hidden { p.dim } else { p.text },
            );
            self.hit_visible(hit, Rect::new(bx, by, cw, 38.0));
        }
        y += h + GAP;

        // ---- dock -----------------------------------------------------------
        let rows = app.settings.dock.len();
        let list_h = if rows == 0 { 42.0 } else { rows as f32 * 36.0 };
        let h = 62.0 + 58.0 + list_h + 44.0 + 10.0;
        self.panel(r, p, x, y, w, h);
        let mut cy = self.panel_head(
            r,
            p,
            x,
            y,
            w,
            "Быстрый доступ",
            "Ярлыки под плеером на странице музыки.",
        );
        self.sep(r, p, x, cy, w);
        cy = self.toggle_row(
            r,
            p,
            x,
            cy,
            w,
            "Показывать док",
            "Полоса с ярлыками внизу музыкальной страницы.",
            Toggle::Dock,
            app.settings.dock_enabled,
        );
        self.sep(r, p, x, cy, w);
        if app.settings.dock.is_empty() {
            r.text(
                "Пока пусто — добавьте .lnk или .exe.",
                x + 20.0,
                cy + 12.0,
                w - 40.0,
                18.0,
                9.4,
                450,
                Align::Left,
                p.dim,
            );
        } else {
            for i in 0..rows {
                let path = app.settings.dock[i].clone();
                let ry = cy + i as f32 * 36.0;
                let hover = self.hover == Some(Hit::DockRemove(i));
                r.fill_circle(x + 34.0, ry + 18.0, 12.0, p.ov(0.06));
                r.icon_folder_outline(x + 34.0, ry + 18.0, 13.0, p.muted, 1.2);
                r.text(
                    &file_name(&path),
                    x + 54.0,
                    ry + 9.0,
                    w - 110.0,
                    18.0,
                    10.2,
                    500,
                    Align::Left,
                    p.text,
                );
                r.text(
                    &path,
                    x + 54.0,
                    ry + 26.0,
                    w - 110.0,
                    12.0,
                    7.4,
                    400,
                    Align::Left,
                    p.dim,
                );
                let dx = x + w - 38.0;
                if hover {
                    r.fill_circle(dx, ry + 18.0, 13.0, Color::rgba(0xFF453A, 0.16));
                }
                r.icon_x(dx, ry + 18.0, 8.5, if hover { p.text } else { p.dim }, 1.5);
                self.hit_visible(Hit::DockRemove(i), Rect::new(dx - 13.0, ry + 5.0, 26.0, 26.0));
            }
        }
        cy += list_h;
        let bx = x + 20.0;
        let bw = w - 40.0;
        let hover = self.hover == Some(Hit::DockAdd);
        r.fill_rrect(
            bx,
            cy + 6.0,
            bw,
            32.0,
            8.0,
            p.ov(if hover { 0.075 } else { 0.04 }),
        );
        r.stroke_rrect(
            bx + 0.5,
            cy + 6.5,
            bw - 1.0,
            31.0,
            7.5,
            1.0,
            p.line,
            true,
        );
        r.icon_plus(bx + bw / 2.0 - 34.0, cy + 22.0, 9.0, p.muted, 1.4);
        r.text_cy(
            "Добавить ярлык",
            bx + bw / 2.0 - 20.0,
            cy + 22.0,
            150.0,
            9.6,
            550,
            Align::Left,
            if hover { p.text } else { p.muted },
        );
        self.hit_visible(Hit::DockAdd, Rect::new(bx, cy + 6.0, bw, 32.0));
        y += h + GAP;

        // ---- welcome name ---------------------------------------------------
        let h = 62.0 + 76.0 + 10.0;
        self.panel(r, p, x, y, w, h);
        let cy = self.panel_head(
            r,
            p,
            x,
            y,
            w,
            "Приветствие",
            "Имя на первой карточке знакомства.",
        );
        self.sep(r, p, x, cy, w);
        let _ = self.text_row(
            r,
            p,
            app,
            x,
            cy,
            w,
            "Имя",
            "Можно оставить пустым",
            "User",
            AiField::Nickname,
            false,
        );
        y + h + GAP
    }

    fn body_apps(&mut self, r: &mut Renderer, p: &Pal, app: &mut App, x: f32, mut y: f32, w: f32) -> f32 {
        // ---- behaviour ------------------------------------------------------
        let browser_rows = system::BROWSER_PROCESSES.len().div_ceil(5);
        let h = 62.0
            + 58.0
            + 24.0
            + browser_rows as f32 * 28.0
            + (browser_rows.saturating_sub(1)) as f32 * 8.0
            + 10.0;
        self.panel(r, p, x, y, w, h);
        let mut cy = self.panel_head(
            r,
            p,
            x,
            y,
            w,
            "Скрытие в программах",
            "Остров уходит за край экрана, пока впереди выбранное приложение.",
        );
        self.sep(r, p, x, cy, w);
        cy = self.toggle_row(
            r,
            p,
            x,
            cy,
            w,
            "Скрывать в выбранных программах",
            "Не мешать просмотру видео и работе в браузере.",
            Toggle::HideForApps,
            app.settings.hide_for_apps,
        );
        r.text(
            "Быстро добавить браузер",
            x + 20.0,
            cy + 4.0,
            w - 40.0,
            16.0,
            8.8,
            600,
            Align::Left,
            p.dim,
        );
        let cols = 5.0;
        let gap = 8.0;
        let cw = (w - 40.0 - gap * (cols - 1.0)) / cols;
        for (i, name) in system::BROWSER_PROCESSES.iter().enumerate() {
            let col = i % 5;
            let row = i / 5;
            let bx = x + 20.0 + col as f32 * (cw + gap);
            let by = cy + 22.0 + row as f32 * (28.0 + gap);
            let on = app
                .settings
                .excluded_apps
                .iter()
                .any(|p| p.eq_ignore_ascii_case(name));
            let hit = Hit::Browser(i);
            let hover = self.hover == Some(hit);
            r.fill_rrect(
                bx,
                by,
                cw,
                28.0,
                7.0,
                if on {
                    p.accent.with_a(0.16)
                } else if hover {
                    p.ov(0.09)
                } else {
                    p.ov(0.05)
                },
            );
            if on {
                r.stroke_rrect(
                    bx + 0.5,
                    by + 0.5,
                    cw - 1.0,
                    27.0,
                    6.5,
                    1.0,
                    p.accent.with_a(0.36),
                    false,
                );
            }
            let label = browser_label(name);
            r.text(
                label,
                bx,
                by + 7.0,
                cw,
                16.0,
                9.0,
                550,
                Align::Center,
                if on { p.text } else { p.muted },
            );
            self.hit_visible(hit, Rect::new(bx, by, cw, 28.0));
        }
        y += h + GAP;

        // ---- exclusion list -------------------------------------------------
        let rows = app.settings.excluded_apps.len();
        let list_h = if rows == 0 { 44.0 } else { rows as f32 * 40.0 };
        let h = 62.0 + list_h + 58.0 + 10.0;
        self.panel(r, p, x, y, w, h);
        let mut cy = self.panel_head(
            r,
            p,
            x,
            y,
            w,
            "Список программ",
            "Имена процессов, при которых остров прячется.",
        );
        self.sep(r, p, x, cy, w);
        if rows == 0 {
            r.text(
                "Список пуст. Добавьте программу или выберите браузер выше.",
                x + 20.0,
                cy + 13.0,
                w - 40.0,
                18.0,
                9.4,
                450,
                Align::Left,
                p.dim,
            );
        } else {
            for i in 0..rows {
                let name = app.settings.excluded_apps[i].clone();
                let ry = cy + i as f32 * 40.0;
                let hover = self.hover == Some(Hit::RemoveApp(i));
                r.fill_circle(x + 34.0, ry + 20.0, 13.0, p.ov(0.055));
                let letter = name
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().to_string())
                    .unwrap_or_else(|| "?".to_string());
                r.text(
                    &letter,
                    x + 27.0,
                    ry + 12.5,
                    14.0,
                    16.0,
                    9.0,
                    650,
                    Align::Center,
                    p.muted,
                );
                r.text(
                    &name,
                    x + 54.0,
                    ry + 11.0,
                    w - 110.0,
                    18.0,
                    10.2,
                    500,
                    Align::Left,
                    p.text,
                );
                let dx = x + w - 38.0;
                if hover {
                    r.fill_circle(dx, ry + 20.0, 13.0, Color::rgba(0xFF453A, 0.16));
                }
                r.icon_x(dx, ry + 20.0, 8.5, if hover { p.text } else { p.dim }, 1.5);
                self.hit_visible(Hit::RemoveApp(i), Rect::new(dx - 13.0, ry + 7.0, 26.0, 26.0));
                if i + 1 < rows {
                    self.sep(r, p, x, ry + 40.0, w);
                }
            }
        }
        cy += list_h;
        let bx = x + 20.0;
        let gap = 10.0;
        let bw = (w - 40.0 - gap) / 2.0;
        self.button(
            r,
            p,
            bx,
            cy + 8.0,
            bw,
            34.0,
            "Выбрать из открытых",
            Hit::PickOpen,
            false,
        );
        self.button(
            r,
            p,
            bx + bw + gap,
            cy + 8.0,
            bw,
            34.0,
            "Указать файл .exe…",
            Hit::PickFile,
            false,
        );
        y + h + GAP
    }
}

impl SettingsUi {
    fn body_ai(&mut self, r: &mut Renderer, p: &Pal, app: &mut App, x: f32, mut y: f32, w: f32) -> f32 {
        // ---- connection -----------------------------------------------------
        let h = 62.0 + 76.0 * 3.0 + 54.0 + 30.0 + 10.0;
        self.panel(r, p, x, y, w, h);
        let mut cy = self.panel_head(
            r,
            p,
            x,
            y,
            w,
            "Подключение",
            "Любой OpenAI-совместимый сервер. Ключ хранится в settings.ini обычным текстом.",
        );
        self.sep(r, p, x, cy, w);
        cy = self.text_row(
            r,
            p,
            app,
            x,
            cy,
            w,
            "Адрес API",
            "например, https://api.openai.com/v1",
            "https://api.openai.com/v1",
            AiField::Base,
            false,
        );
        self.sep(r, p, x, cy, w);
        cy = self.text_row(
            r,
            p,
            app,
            x,
            cy,
            w,
            "Ключ",
            "не показывается, пока поле не в фокусе",
            "sk-…",
            AiField::Key,
            true,
        );
        self.sep(r, p, x, cy, w);
        cy = self.text_row(
            r,
            p,
            app,
            x,
            cy,
            w,
            "Модель",
            "имя модели на вашем сервере",
            "gpt-4o-mini",
            AiField::Model,
            false,
        );
        self.sep(r, p, x, cy, w);
        cy = self.segment_row(
            r,
            p,
            x,
            cy,
            w,
            "Режим API",
            280.0,
            &[
                (
                    "Chat",
                    app.settings.ai_mode == system::AiMode::ChatCompletions,
                    Hit::AiMode(system::AiMode::ChatCompletions),
                ),
                (
                    "Responses",
                    app.settings.ai_mode == system::AiMode::Responses,
                    Hit::AiMode(system::AiMode::Responses),
                ),
            ],
        );
        r.text(
            "Chat — /chat/completions, Responses — /responses. Выберите тот, который поддерживает сервер.",
            x + 20.0,
            cy + 2.0,
            w - 40.0,
            28.0,
            9.0,
            450,
            Align::Left,
            p.dim,
        );
        y += h + GAP;

        // ---- agent ----------------------------------------------------------
        let h = 62.0 + 76.0 + 58.0 * 2.0 + 10.0;
        self.panel(r, p, x, y, w, h);
        let mut cy = self.panel_head(
            r,
            p,
            x,
            y,
            w,
            "Агент",
            "Ассистент может читать файлы и выполнять команды в выбранной папке.",
        );
        self.sep(r, p, x, cy, w);
        cy = self.text_row(
            r,
            p,
            app,
            x,
            cy,
            w,
            "Рабочая папка",
            "пусто — папка запуска",
            "D:\\project",
            AiField::Workspace,
            false,
        );
        self.sep(r, p, x, cy, w);
        cy = self.toggle_row(
            r,
            p,
            x,
            cy,
            w,
            "Режим агента",
            "Разрешить инструменты: чтение, правка файлов, команды.",
            Toggle::Agent,
            app.settings.ai_agent,
        );
        self.sep(r, p, x, cy, w);
        let _ = self.toggle_row(
            r,
            p,
            x,
            cy,
            w,
            "Подтверждать опасное",
            "Спрашивать перед удалением файлов и запуском команд.",
            Toggle::Confirm,
            app.settings.ai_confirm,
        );
        y += h + GAP;

        // ---- character ------------------------------------------------------
        let h = 62.0 + 150.0 + 10.0;
        self.panel(r, p, x, y, w, h);
        let cy = self.panel_head(
            r,
            p,
            x,
            y,
            w,
            "Характер",
            "Системный промпт отправляется перед каждым разговором.",
        );
        self.sep(r, p, x, cy, w);
        let _ = self.text_area(
            r,
            p,
            app,
            x,
            cy,
            w,
            "Системный промпт",
            "Enter — новая строка",
            "Ты — полезный ассистент внутри MellowBar…",
            AiField::System,
        );
        y += h + GAP;

        // ---- quick link -----------------------------------------------------
        let h = 62.0 + 44.0 + 10.0;
        self.panel(r, p, x, y, w, h);
        let cy = self.panel_head(
            r,
            p,
            x,
            y,
            w,
            "Проверка",
            "Настройки применяются сразу; новый чат начнётся с ними.",
        );
        self.button(
            r,
            p,
            x + 20.0,
            cy + 2.0,
            168.0,
            32.0,
            "Открыть чат",
            Hit::OpenChat,
            true,
        );
        self.button(
            r,
            p,
            x + 20.0 + 180.0,
            cy + 2.0,
            148.0,
            32.0,
            "Сбросить",
            Hit::Reset,
            false,
        );
        y + h + GAP
    }

    fn body_updates(
        &mut self,
        r: &mut Renderer,
        p: &Pal,
        app: &mut App,
        x: f32,
        mut y: f32,
        w: f32,
    ) -> f32 {
        // ---- version --------------------------------------------------------
        let h = 62.0 + 108.0 + 10.0;
        self.panel(r, p, x, y, w, h);
        let cy = self.panel_head(
            r,
            p,
            x,
            y,
            w,
            "Версия",
            "Текущая сборка и состояние обновлений.",
        );
        self.sep(r, p, x, cy, w);
        r.text(
            &format!("v{}", update::VERSION),
            x + 20.0,
            cy + 12.0,
            200.0,
            32.0,
            22.0,
            700,
            Align::Left,
            p.text,
        );
        let state = app.update_state.clone();
        let (status, detail, action) = match &state {
            State::Idle => (
                "Установлена последняя известная версия.".to_string(),
                "Проверка идёт автоматически раз в несколько часов.".to_string(),
                0,
            ),
            State::Checking => (
                "Проверяем GitHub…".to_string(),
                "Это занимает пару секунд.".to_string(),
                1,
            ),
            State::Available(release) => (
                format!("Доступна версия {}", release.version),
                "Скачаем новый exe и заменим текущий при перезапуске.".to_string(),
                2,
            ),
            State::Installing => (
                "Скачиваем и устанавливаем…".to_string(),
                "Не закрывайте MellowBar до завершения.".to_string(),
                1,
            ),
            State::Failed(message) => (
                "Не удалось проверить обновления".to_string(),
                message.clone(),
                3,
            ),
        };
        r.text(
            &status,
            x + 20.0,
            cy + 50.0,
            w - 340.0,
            20.0,
            10.4,
            600,
            Align::Left,
            p.text,
        );
        r.text_wrap(
            &detail,
            x + 20.0,
            cy + 70.0,
            w - 340.0,
            36.0,
            9.2,
            450,
            Align::Left,
            p.dim,
        );

        let bx = x + w - 300.0;
        match action {
            0 => {
                self.button(r, p, bx, cy + 24.0, 130.0, 34.0, "Проверить", Hit::UpdateCheck, false);
                self.button(r, p, bx + 142.0, cy + 24.0, 138.0, 34.0, "Страница", Hit::UpdatePage, false);
            }
            1 => {
                r.fill_rrect(bx, cy + 24.0, 280.0, 34.0, 9.0, p.ov(0.05));
                r.fill_circle(bx + 18.0, cy + 41.0, 5.0, p.accent.with_a(0.8));
                r.text_cy(
                    "Подождите…",
                    bx + 30.0,
                    cy + 41.0,
                    180.0,
                    9.8,
                    550,
                    Align::Left,
                    p.muted,
                );
            }
            2 => {
                self.button(r, p, bx, cy + 24.0, 150.0, 34.0, "Установить", Hit::UpdateNow, true);
                self.button(r, p, bx + 162.0, cy + 24.0, 118.0, 34.0, "Страница", Hit::UpdatePage, false);
            }
            _ => {
                self.button(r, p, bx, cy + 24.0, 130.0, 34.0, "Повторить", Hit::UpdateCheck, false);
                self.button(r, p, bx + 142.0, cy + 24.0, 138.0, 34.0, "Страница", Hit::UpdatePage, false);
            }
        }
        y += h + GAP;

        // ---- source ---------------------------------------------------------
        let h = 62.0 + 108.0 + 10.0;
        self.panel(r, p, x, y, w, h);
        let cy = self.panel_head(
            r,
            p,
            x,
            y,
            w,
            "Источник сборок",
            "Репозиторий, откуда берутся релизы и файлы обновления.",
        );
        self.sep(r, p, x, cy, w);
        let repo = app.settings.update_repo.clone();
        let pill_w = w - 40.0;
        r.fill_rrect(x + 20.0, cy + 12.0, pill_w, 36.0, 9.0, p.ov(0.05));
        r.stroke_rrect(x + 20.5, cy + 12.5, pill_w - 1.0, 35.0, 8.5, 1.0, p.line, false);
        r.icon_folder_outline(x + 38.0, cy + 30.0, 13.0, p.muted, 1.2);
        r.text(
            if repo.trim().is_empty() { "не задан" } else { repo.as_str() },
            x + 54.0,
            cy + 21.0,
            pill_w - 70.0,
            18.0,
            10.2,
            500,
            Align::Left,
            p.text,
        );
        r.text(
            "Меняется в settings.ini: update_repo=owner/name. Пустое значение отключает проверку.",
            x + 20.0,
            cy + 58.0,
            w - 40.0,
            20.0,
            9.0,
            450,
            Align::Left,
            p.dim,
        );
        self.button(
            r,
            p,
            x + 20.0,
            cy + 78.0,
            148.0,
            30.0,
            "Открыть GitHub",
            Hit::Github,
            false,
        );
        y + h + GAP
    }

    fn body_about(&mut self, r: &mut Renderer, p: &Pal, app: &mut App, x: f32, mut y: f32, w: f32) -> f32 {
        // ---- hero -----------------------------------------------------------
        let h = 238.0;
        self.panel(r, p, x, y, w, h);
        // The brand mark on dark glass: the real logo, not a mock capsule.
        let tx = x + 42.0;
        let ty = y + 40.0;
        let tile = 88.0;
        r.fill_ellipse(tx + tile * 0.5, ty + tile * 0.5, 62.0, 48.0, p.accent.with_a(0.13));
        r.fill_rrect_vgradient(
            tx,
            ty,
            tile,
            tile,
            24.0,
            &[
                (0.0, Color::rgb(0x2C2C36)),
                (1.0, Color::rgb(0x0E0E12)),
            ],
        );
        r.fill_rrect_vgradient(
            tx,
            ty,
            tile,
            tile * 0.55,
            24.0,
            &[(0.0, Color::rgba(0xFFFFFF, 0.10)), (1.0, Color::rgba(0xFFFFFF, 0.0))],
        );
        r.stroke_rrect(
            tx + 0.5,
            ty + 0.5,
            tile - 1.0,
            tile - 1.0,
            23.5,
            1.0,
            p.ov(0.14),
            false,
        );
        draw_logo(r, tx + 9.0, ty + 9.0, tile - 18.0, tile - 18.0);
        r.text(
            "MellowBar",
            x + 158.0,
            y + 54.0,
            340.0,
            40.0,
            27.0,
            700,
            Align::Left,
            p.text,
        );
        let vw = r.text_width("MellowBar", 27.0, 700);
        let pill_x = x + 158.0 + vw + 14.0;
        r.fill_rrect(pill_x, y + 64.0, 72.0, 22.0, 11.0, p.ov(0.07));
        r.text(
            &format!("v{}", update::VERSION),
            pill_x,
            y + 69.0,
            72.0,
            16.0,
            9.2,
            600,
            Align::Center,
            p.muted,
        );
        r.text(
            "Тихий остров для Windows: музыка, погода и повседневные мелочи.\nСобран на Rust и Direct2D, без Electron и лишних зависимостей.",
            x + 42.0,
            y + 140.0,
            w - 84.0,
            46.0,
            10.2,
            450,
            Align::Left,
            p.muted,
        );
        self.button(
            r,
            p,
            x + 42.0,
            y + 184.0,
            160.0,
            34.0,
            "Открыть чат",
            Hit::OpenChat,
            true,
        );
        self.button(
            r,
            p,
            x + 214.0,
            y + 184.0,
            132.0,
            34.0,
            "GitHub",
            Hit::Github,
            false,
        );
        self.button(
            r,
            p,
            x + 358.0,
            y + 184.0,
            132.0,
            34.0,
            "Issues",
            Hit::Issues,
            false,
        );
        let _ = app;
        y += h + GAP;

        // ---- links ----------------------------------------------------------
        let h = 62.0 + 58.0 * 3.0 + 10.0;
        self.panel(r, p, x, y, w, h);
        let mut cy = self.panel_head(
            r,
            p,
            x,
            y,
            w,
            "Ссылки",
            "Исходники, обратная связь и условия использования.",
        );
        self.sep(r, p, x, cy, w);
        cy = self.action_row(
            r,
            p,
            x,
            cy,
            w,
            "GitHub",
            "github.com/fenamental/MellowBar",
            "Открыть",
            Hit::Github,
            false,
        );
        self.sep(r, p, x, cy, w);
        cy = self.action_row(
            r,
            p,
            x,
            cy,
            w,
            "Сообщить о проблеме",
            "Ошибки, идеи и пожелания — в Issues.",
            "Issues",
            Hit::Issues,
            false,
        );
        self.sep(r, p, x, cy, w);
        let _ = self.action_row(
            r,
            p,
            x,
            cy,
            w,
            "Лицензия",
            "GPL-3.0: свободное ПО; производные работы — под той же лицензией.",
            "Открыть",
            Hit::License,
            false,
        );
        y += h + GAP;

        // ---- credits --------------------------------------------------------
        let h = 62.0 + 66.0 + 10.0;
        self.panel(r, p, x, y, w, h);
        let cy = self.panel_head(
            r,
            p,
            x,
            y,
            w,
            "Данные",
            "Погода — Open-Meteo. Обложки и поиск — iTunes Search API.",
        );
        r.text_wrap(
            "MellowBar не собирает телеметрию. Настройки и чаты лежат в %APPDATA%\\MellowBar на этом компьютере.",
            x + 20.0,
            cy + 8.0,
            w - 40.0,
            40.0,
            9.4,
            450,
            Align::Left,
            p.dim,
        );
        y + h + GAP
    }

    fn search_view(&mut self, r: &mut Renderer, p: &Pal, app: &App) -> f32 {
        let x = CONTENT_X;
        let w = CONTENT_W;
        let mut y = CONTENT_TOP - self.scroll;
        let found = results(&self.search);
        r.text(
            "Результаты поиска",
            x,
            y,
            260.0,
            24.0,
            12.2,
            650,
            Align::Left,
            p.text,
        );
        r.text(
            &format!("{} совпадений", found.len()),
            x + w - 140.0,
            y + 4.0,
            140.0,
            18.0,
            9.4,
            450,
            Align::Right,
            p.dim,
        );
        y += 34.0;
        if found.is_empty() {
            r.text(
                "Ничего не найдено. Попробуйте «прозрачность», «задержка» или «модель».",
                x + 4.0,
                y + 18.0,
                w - 8.0,
                20.0,
                10.0,
                450,
                Align::Left,
                p.dim,
            );
            return y + 80.0;
        }
        for idx in found {
            let entry = &ENTRIES[idx];
            let row_h = 54.0;
            let hit = Hit::Result(idx);
            let hover = self.hover == Some(hit);
            r.fill_rrect(
                x,
                y,
                w,
                row_h - 6.0,
                10.0,
                if hover { p.ov(0.06) } else { p.ov(0.022) },
            );
            r.fill_circle(x + 28.0, y + 24.0, 13.0, p.accent.with_a(0.13));
            let g = r.path(|b| {
                b.m(x + 23.0, y + 24.0);
                b.l(x + 30.0, y + 24.0);
                b.m(x + 28.0, y + 20.0);
                b.l(x + 33.0, y + 24.0);
                b.l(x + 28.0, y + 28.0);
            });
            if let Ok(g) = g {
                r.stroke_path(&g, 1.5, p.accent_text);
            }
            r.text(
                entry.title,
                x + 50.0,
                y + 9.0,
                w - 190.0,
                19.0,
                10.6,
                550,
                Align::Left,
                p.text,
            );
            r.text(
                entry.section.title(),
                x + 50.0,
                y + 28.0,
                w - 190.0,
                15.0,
                8.6,
                450,
                Align::Left,
                p.dim,
            );
            r.fill_rrect(
                x + w - 130.0,
                y + 13.0,
                104.0,
                22.0,
                11.0,
                p.ov(0.05),
            );
            r.text(
                entry.section.title(),
                x + w - 130.0,
                y + 17.5,
                104.0,
                16.0,
                8.4,
                550,
                Align::Center,
                p.muted,
            );
            self.hit_visible(hit, Rect::new(x, y, w, row_h - 6.0));
            y += row_h;
        }
        let _ = app;
        y + 14.0
    }

    fn picker_view(&mut self, r: &mut Renderer, p: &Pal, app: &App) {
        let items = self.picker.clone().unwrap_or_default();
        r.fill_rect(0.0, 0.0, W, H, Color::rgba(0x000000, 0.46));
        let cw = 560.0;
        let ch = 480.0;
        let x = (W - cw) / 2.0;
        let y = (H - ch) / 2.0;
        for i in (0..7).rev() {
            let grow = i as f32 * 2.6;
            r.fill_rrect(
                x - grow,
                y - grow + 12.0,
                cw + grow * 2.0,
                ch + grow * 2.0,
                18.0 + grow,
                Color::rgba(0x000000, 0.035),
            );
        }
        r.fill_rrect(x, y, cw, ch, 18.0, p.bg0);
        r.stroke_rrect(x + 0.5, y + 0.5, cw - 1.0, ch - 1.0, 17.5, 1.0, p.line, false);
        r.text(
            "Программы",
            x + 24.0,
            y + 20.0,
            cw - 48.0,
            24.0,
            14.0,
            650,
            Align::Left,
            p.text,
        );
        r.text(
            "Отметьте процессы, при которых остров должен прятаться.",
            x + 24.0,
            y + 46.0,
            cw - 48.0,
            18.0,
            9.4,
            450,
            Align::Left,
            p.muted,
        );

        let lx = x + 20.0;
        let ly = y + 76.0;
        let lw = cw - 40.0;
        let lh = 326.0;
        self.picker_max = (items.len() as f32 * 34.0 - lh).max(0.0);
        self.picker_scroll = self.picker_scroll.clamp(0.0, self.picker_max);
        r.fill_rrect(lx, ly, lw, lh, 12.0, p.ov(0.025));
        r.stroke_rrect(lx + 0.5, ly + 0.5, lw - 1.0, lh - 1.0, 11.5, 1.0, p.line, false);
        r.push_round_clip(lx + 1.0, ly + 1.0, lw - 2.0, lh - 2.0, 11.0, 1.0);
        for (i, name) in items.iter().enumerate() {
            let ry = ly + 6.0 + i as f32 * 34.0 - self.picker_scroll;
            if ry + 34.0 < ly - 2.0 || ry > ly + lh + 2.0 {
                continue;
            }
            let hit = Hit::Pick(i);
            let selected = app
                .settings
                .excluded_apps
                .iter()
                .any(|p| p.eq_ignore_ascii_case(name));
            let hover = self.hover == Some(hit);
            if hover {
                r.fill_rrect(lx + 6.0, ry, lw - 12.0, 30.0, 8.0, p.ov(0.06));
            }
            let bx = lx + 16.0;
            let by = ry + 8.0;
            if selected {
                r.fill_rrect(bx, by, 15.0, 15.0, 4.0, p.accent);
                r.icon_check(bx + 7.5, by + 7.5, 8.0, on_accent(p.accent), 1.7);
            } else {
                r.stroke_rrect(bx + 0.5, by + 0.5, 14.0, 14.0, 3.5, 1.2, p.dim, false);
            }
            r.text(
                name,
                lx + 42.0,
                ry + 7.0,
                lw - 66.0,
                18.0,
                10.2,
                500,
                Align::Left,
                if selected { p.text } else { p.muted },
            );
            // The list is clipped, so hits are registered only for rows that
            // are fully visible inside it.
            if ry >= ly && ry + 30.0 <= ly + lh {
                self.hits.push((hit, Rect::new(lx + 8.0, ry, lw - 16.0, 30.0)));
            }
        }
        r.pop_round_clip();
        if self.picker_max > 0.5 {
            let track_h = lh - 12.0;
            let thumb = (track_h * lh / (lh + self.picker_max)).clamp(36.0, track_h);
            let ty = ly + 6.0 + (track_h - thumb) * (self.picker_scroll / self.picker_max);
            r.fill_rrect(lx + lw - 7.0, ly + 6.0, 3.0, track_h, 1.5, p.ov(0.04));
            r.fill_rrect(lx + lw - 7.0, ty, 3.0, thumb, 1.5, p.ov(0.18));
        }

        let selected = app.settings.excluded_apps.len();
        r.text(
            &format!("Выбрано: {}", selected),
            x + 24.0,
            y + ch - 44.0,
            200.0,
            18.0,
            9.4,
            450,
            Align::Left,
            p.dim,
        );
        self.button(
            r,
            p,
            x + cw - 144.0,
            y + ch - 50.0,
            120.0,
            34.0,
            "Готово",
            Hit::PickDone,
            true,
        );
    }

    fn scrollbar(&mut self, r: &mut Renderer, p: &Pal) {
        if self.max_scroll <= 0.5 {
            return;
        }
        let x = CONTENT_X + CONTENT_W + 12.0;
        let y = CONTENT_TOP;
        let h = CONTENT_H;
        let hover = self.hover == Some(Hit::Scroll) || self.press == Some(Hit::Scroll);
        r.fill_rrect(x, y, 5.0, h, 2.5, p.ov(0.035));
        let thumb = self.scroll_thumb_h(h);
        let frac = (self.scroll / self.max_scroll).clamp(0.0, 1.0);
        let ty = y + (h - thumb) * frac;
        r.fill_rrect(
            x,
            ty,
            5.0,
            thumb,
            2.5,
            p.ov(if hover { 0.28 } else { 0.15 }),
        );
        self.hits.push((Hit::Scroll, Rect::new(x - 4.0, y, 13.0, h)));
    }
}

