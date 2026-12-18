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
use crate::render::{Align, Color, Renderer};
use crate::system::{self, IslandShape, IslandSkin, IslandTheme, TimeFormat};
use crate::update::{self, State};

pub const W: f32 = 1100.0;
pub const H: f32 = 716.0;
const MARGIN: f32 = 18.0;
const CARD_W: f32 = W - MARGIN * 2.0;
const CARD_H: f32 = H - MARGIN * 2.0;
const SIDEBAR_W: f32 = 272.0;
const HEADER_H: f32 = 82.0;
const CONTENT_X: f32 = MARGIN + SIDEBAR_W + 32.0;
const CONTENT_W: f32 = W - MARGIN * 2.0 - SIDEBAR_W - 66.0;
const CONTENT_TOP: f32 = 168.0;
const CONTENT_BOTTOM: f32 = H - MARGIN - 16.0;
const CONTENT_H: f32 = CONTENT_BOTTOM - CONTENT_TOP;
const GAP: f32 = 16.0;

const ACCENTS: [u32; 10] = [
    0xFF9F0A, 0xF5F5F7, 0xFF453A, 0xFF6FB5, 0xBF5AF2, 0x5E5CE6, 0x0A84FF, 0x64D2FF,
    0x30D158, 0xFFD60A,
];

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
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Slider {
    Scale,
    Width,
    Opacity,
    Eq,
    OpenDelay,
    CloseDelay,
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
    Pick(usize),
    PickDone,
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
    Entry { title: "Скрывать в играх", section: Section::General, keys: "игры fullscreen полный экран скрыть" },
    Entry { title: "Выход", section: Section::General, keys: "выйти закрыть quit завершить" },
    Entry { title: "Форма острова", section: Section::Appearance, keys: "форма капсула чёлка вырез notch capsule" },
    Entry { title: "Скин острова", section: Section::Appearance, keys: "скин жидкий желе анимация внешний вид" },
    Entry { title: "Размер интерфейса", section: Section::Appearance, keys: "размер масштаб текст крупнее scale" },
    Entry { title: "Ширина острова", section: Section::Appearance, keys: "ширина панель размер" },
    Entry { title: "Прозрачность", section: Section::Appearance, keys: "прозрачность стекло размытие opacity" },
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
    Entry { title: "Лицензия", section: Section::About, keys: "лицензия mit код" },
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
}

fn luminance(hex: u32) -> f32 {
    let r = ((hex >> 16) & 0xFF) as f32 / 255.0;
    let g = ((hex >> 8) & 0xFF) as f32 / 255.0;
    let b = (hex & 0xFF) as f32 / 255.0;
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn palette(app: &App) -> Pal {
    let light = match app.settings.theme {
        IslandTheme::Dark => false,
        IslandTheme::Light => true,
        IslandTheme::Auto => app.system_light,
    };
    let accent = Color::rgb(app.settings.accent_color);
    let (h, s, v) = accent.to_hsv();
    let accent_text = if light {
        Color::from_hsv(h, s, (v * 0.74).min(0.72))
    } else {
        accent
    };
    if light {
        Pal {
            bg0: Color::rgb(0xFBFBFD),
            bg1: Color::rgb(0xF0F0F4),
            side: Color::rgba(0x000000, 0.025),
            card: Color::rgb(0xFFFFFF),
            line: Color::rgba(0x000000, 0.08),
            text: Color::rgb(0x18181C),
            muted: Color::rgba(0x000000, 0.58),
            dim: Color::rgba(0x000000, 0.38),
            light: true,
            accent,
            accent_text,
        }
    } else {
        Pal {
            bg0: Color::rgb(0x1B1B20),
            bg1: Color::rgb(0x131316),
            side: Color::rgba(0xFFFFFF, 0.018),
            card: Color::rgba(0xFFFFFF, 0.045),
            line: Color::rgba(0xFFFFFF, 0.075),
            text: Color::rgb(0xF4F4F7),
            muted: Color::rgb(0x9B9BA4),
            dim: Color::rgb(0x6E6E78),
            light: false,
            accent,
            accent_text,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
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
    anim_until: Option<Instant>,
    toggle_anims: Vec<(Hit, f32)>,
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
            anim_until: None,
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
                self.dirty = true;
            }
        }
    }

    fn close(&mut self, app: &mut App) {
        if !self.hwnd.0.is_null() {
            let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
        }
        self.open = false;
        self.picker = None;
        self.search.clear();
        self.search_active = false;
        self.preview_open = false;
        app.unfocus_ai();
        app.dialog_open = false;
        app.dirty = true;
    }

    fn render(&mut self, app: &mut App) {
        let Some(mut r) = self.renderer.take() else {
            return;
        };
        r.begin();
        self.draw(&mut r, app);
        r.end();
        if !self.hwnd.0.is_null() {
            r.present_size(self.hwnd, W, H);
        }
        self.renderer = Some(r);
        self.dirty = false;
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

    fn toggle_anim(&mut self, hit: Hit, on: bool) -> f32 {
        let target = if on { 1.0 } else { 0.0 };
        let Some(i) = self.toggle_anims.iter().position(|(h, _)| *h == hit) else {
            self.toggle_anims.push((hit, target));
            return target;
        };
        let dt = self.dt;
        let mut value = self.toggle_anims[i].1;
        if dt <= 0.0 || (value - target).abs() < 0.001 {
            value = target;
        } else {
            let k = 1.0 - (-dt / 0.055).exp();
            value += (target - value) * k;
            if (target - value).abs() < 0.006 {
                value = target;
            } else {
                self.dirty = true;
            }
        }
        self.toggle_anims[i].1 = value;
        value
    }
}

unsafe fn register_class(icon: HICON) -> HINSTANCE {
    let hmodule = GetModuleHandleW(None).unwrap_or_default();
    let hinstance = HINSTANCE(hmodule.0);
    let wc = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: icon,
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        hbrBackground: HBRUSH(null_mut()),
        lpszMenuName: windows::core::PCWSTR::null(),
        lpszClassName: w!("MellowBarSettings"),
    };
    let _ = RegisterClassW(&wc);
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
    let scale = 2.0;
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
        }
        r.begin();
        ui.draw(&mut r, app);
        r.end();
        let path = format!("{}\\{}.png", dir, name);
        r.save_png(&path, Some(Color::rgb(0x1B1B1D)));
    }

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

pub fn request(app: &mut App, section: SettingsSection, icon: HICON) {
    unsafe {
        if UI.is_null() {
            UI = Box::into_raw(Box::new(SettingsUi::blank()));
        }
        let ui = &mut *UI;
        APP = app as *mut App;
        // The settings window follows the system DPI only: the island's own
        // interface scale should not make the control panel enormous.
        let scale = (GetDpiForSystem() as f32 / 96.0).clamp(1.0, 2.6);
        ui.ensure_renderer(scale);

        let mut fresh = false;
        if ui.hwnd.0.is_null() {
            let hinstance = register_class(icon);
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
        ui.preview_open = false;
        ui.preview_t = 0.0;
        ui.dirty = true;
        ui.last = Instant::now();
        ui.next_blink = Instant::now();

        app.dialog_open = true;
        app.unfocus_ai();
        app.set_expanded(false);

        let _ = ShowWindow(ui.hwnd, SW_SHOW);
        let _ = SetForegroundWindow(ui.hwnd);
        let _ = SetFocus(ui.hwnd);
        ui.render(app);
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

        let target = if ui.preview_open { 1.0 } else { 0.0 };
        if (ui.preview_t - target).abs() > 0.005 {
            let k = 1.0 - (-ui.dt / 0.09).exp();
            ui.preview_t += (target - ui.preview_t) * k;
            ui.dirty = true;
        } else {
            ui.preview_t = target;
        }

        if let Some(until) = ui.anim_until {
            if now < until {
                ui.dirty = true;
            } else {
                ui.anim_until = None;
            }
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
        if ui.dirty {
            ui.render(app);
        }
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
        }
        app.dirty = true;
        self.dirty = true;
    }

    fn commit_slider(&mut self, app: &mut App, slider: Slider) {
        match slider {
            Slider::Scale => app.apply_ui_scale_pct(app.settings.ui_scale),
            Slider::Width => app.apply_width_pct(app.settings.width),
            Slider::Opacity => app.apply_opacity_pct(app.settings.opacity),
            Slider::Eq | Slider::OpenDelay | Slider::CloseDelay => app.save(),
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
        }
        self.anim_until = Some(Instant::now() + Duration::from_millis(260));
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
                app.apply_opacity_pct(defaults.opacity);
                app.apply_width_pct(defaults.width);
                app.apply_ui_scale_pct(defaults.ui_scale);
                self.preview_open = false;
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
        WM_KEYDOWN => {
            let key = w.0 as u16;
            let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
            ui.key(app, key, ctrl, shift);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let dpi = (w.0 & 0xFFFF) as f32;
            let scale = (dpi / 96.0).clamp(1.0, 2.6);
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
    fn draw(&mut self, r: &mut Renderer, app: &mut App) {
        self.hits.clear();
        self.text_hits.clear();
        let p = palette(app);
        self.frame(r, &p);
        self.title_bar(r, &p, app);
        self.sidebar(r, &p, app);

        let now = Instant::now();
        if let Some(until) = self.quit_armed {
            if now >= until {
                self.quit_armed = None;
            }
        }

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
            p.text,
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
            p.muted,
        );
        if matches!(self.section, Section::Appearance | Section::Widgets) {
            self.reset_button(r, &p);
        }

        // ---- scrollable body ------------------------------------------------
        r.push_round_clip(
            CONTENT_X - 8.0,
            CONTENT_TOP - 6.0,
            CONTENT_W + 30.0,
            CONTENT_H + 12.0,
            10.0,
            1.0,
        );
        let bottom = if !self.search.trim().is_empty() {
            self.search_view(r, &p, app)
        } else {
            self.section_body(r, &p, app)
        };
        r.pop_round_clip();

        self.max_scroll = (bottom - CONTENT_TOP - CONTENT_H + 24.0).max(0.0);
        if self.scroll > self.max_scroll {
            self.scroll = self.max_scroll;
        }
        self.scroll_target = self.scroll_target.clamp(0.0, self.max_scroll);
        self.scrollbar(r, &p);

        if self.picker.is_some() {
            // The modal owns the pointer: drop every hit that belongs to the
            // page behind it so nothing can be clicked through the veil.
            self.hits.clear();
            self.picker_view(r, &p, app);
        }
    }

    fn frame(&self, r: &mut Renderer, p: &Pal) {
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
        r.push_round_clip(MARGIN, MARGIN, CARD_W, CARD_H, 20.0, 1.0);
        r.fill_vgradient(
            MARGIN,
            MARGIN,
            CARD_W,
            CARD_H,
            &[(0.0, p.bg0), (1.0, p.bg1)],
        );
        r.fill_rect(MARGIN, MARGIN + HEADER_H, SIDEBAR_W, CARD_H - HEADER_H, p.side);
        r.pop_round_clip();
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
        // Capsule mark: a tiny island with three equalizer bars.
        let mx = MARGIN + 26.0;
        let my = MARGIN + 32.0;
        r.fill_rrect(mx, my - 9.0, 34.0, 19.0, 9.5, p.accent);
        for (i, h) in [6.0f32, 10.0, 7.0].iter().enumerate() {
            let x = mx + 9.0 + i as f32 * 6.0;
            r.fill_rrect(
                x,
                my + 4.0 - *h / 2.0,
                2.4,
                *h,
                1.2,
                Color::rgba(0x000000, 0.62),
            );
        }
        r.text(
            "MellowBar",
            mx + 46.0,
            my - 9.0,
            220.0,
            22.0,
            15.5,
            700,
            Align::Left,
            p.text,
        );
        let vw = r.text_width("Настройки", 9.0, 600);
        let word_w = r.text_width("MellowBar", 15.5, 700);
        let pill_x = mx + 46.0 + word_w + 12.0;
        let pill_w = vw + 22.0;
        r.fill_rrect(
            pill_x,
            my - 7.0,
            pill_w,
            17.0,
            8.5,
            p.ov(0.06),
        );
        r.text(
            "Настройки",
            pill_x,
            my - 8.0,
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

        r.push_round_clip(text_x, sy + 2.0, text_w, sh - 4.0, 6.0, 1.0);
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
        r.pop_round_clip();
        self.hit(search, Rect::new(sx, sy, sw, sh));

        // ---- navigation -----------------------------------------------------
        let labels = ["ОСТРОВ", "ПРИЛОЖЕНИЕ", "СИСТЕМА"];
        let row_h = 35.0;
        let row_gap = 2.0;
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
                let hit = Hit::Nav(*section);
                let active = self.section == *section && self.search.trim().is_empty();
                let hover = self.hover == Some(hit) && !active;
                let x = MARGIN + 14.0;
                let w = SIDEBAR_W - 28.0;
                if active {
                    r.fill_rrect(x, y, w, row_h, 9.0, p.accent.with_a(0.14));
                    r.fill_rrect(
                        x + 3.0,
                        y + 9.0,
                        3.0,
                        row_h - 18.0,
                        1.5,
                        p.accent,
                    );
                } else if hover {
                    r.fill_rrect(x, y, w, row_h, 9.0, p.ov(0.05));
                }
                let icon_col = if active { p.accent_text } else { p.muted };
                self.nav_icon(r, *section, x + 22.0, y + row_h / 2.0, icon_col);
                r.text(
                    section.title(),
                    x + 42.0,
                    y + row_h / 2.0 - 6.5,
                    w - 62.0,
                    20.0,
                    11.6,
                    550,
                    Align::Left,
                    if active { p.text } else { p.muted },
                );
                self.hit(hit, Rect::new(x, y, w, row_h));
                y += row_h + row_gap;
            }
            y += 14.0;
        }

        // ---- footer ---------------------------------------------------------
        let fx = MARGIN + 18.0;
        let fw = SIDEBAR_W - 36.0;
        let fy = H - MARGIN - 78.0;
        r.fill_rrect(fx, fy, fw, 60.0, 12.0, p.ov(0.035));
        r.stroke_rrect(fx + 0.5, fy + 0.5, fw - 1.0, 59.0, 11.5, 1.0, p.line, false);
        r.fill_circle(fx + 26.0, fy + 30.0, 16.0, p.accent.with_a(0.16));
        r.fill_rrect(fx + 15.0, fy + 25.0, 22.0, 11.0, 5.5, p.accent);
        for i in 0..3 {
            r.fill_rrect(
                fx + 19.5 + i as f32 * 4.0,
                fy + 29.0 - [2.0f32, 3.2, 2.4][i] / 2.0,
                1.6,
                [2.0f32, 3.2, 2.4][i],
                0.8,
                Color::rgba(0x000000, 0.55),
            );
        }
        r.text(
            "MellowBar",
            fx + 50.0,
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
            fx + 50.0,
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
        let track = if on {
            mix(p.accent.with_a(0.35), p.accent, t)
        } else {
            mix(p.ov(0.10), p.ov(0.16), t)
        };
        r.fill_rrect(sx, sy, sw, sh, sh / 2.0, track);
        let knob = 18.0;
        let kx = sx + 3.0 + t * (sw - knob - 6.0);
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
        let f = frac.clamp(0.0, 1.0);
        r.fill_rrect(tx, ty - 2.0, (tw * f).max(4.0), 4.0, 2.0, p.accent);
        let kx = tx + tw * f;
        if hover {
            r.fill_circle(kx, ty, 8.0, p.accent.with_a(0.18));
        }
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
        for (i, (text, active, hit)) in items.iter().enumerate() {
            let sx = bx + 3.0 + i as f32 * seg;
            let sw = seg - 2.0;
            if *active {
                r.fill_rrect(sx, by + 3.0, sw, bh - 6.0, 7.0, p.accent);
            } else if self.hover == Some(*hit) {
                r.fill_rrect(sx, by + 3.0, sw, bh - 6.0, 7.0, p.ov(0.06));
            }
            r.text(
                text,
                sx,
                by + 7.5,
                sw,
                18.0,
                9.8,
                600,
                Align::Center,
                if *active { on_accent(p.accent) } else { p.muted },
            );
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

    // ---- preview ------------------------------------------------------------

    fn preview_panel(&mut self, r: &mut Renderer, p: &Pal, app: &App, x: f32, y: f32, w: f32) -> f32 {
        let h = 242.0;
        self.panel(r, p, x, y, w, h);
        r.text("Превью", x + 20.0, y + 15.0, 220.0, 22.0, 12.2, 650, Align::Left, p.text);
        r.text(
            "Так остров выглядит с текущими настройками",
            x + 20.0,
            y + 36.0,
            320.0,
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

        let sx = x + 16.0;
        let sy = y + 58.0;
        let sw = w - 32.0;
        let sh = 168.0;
        r.fill_rrect(
            sx,
            sy,
            sw,
            sh,
            13.0,
            if p.light {
                Color::rgba(0x000000, 0.035)
            } else {
                Color::rgba(0x000000, 0.22)
            },
        );
        r.stroke_rrect(sx + 0.5, sy + 0.5, sw - 1.0, sh - 1.0, 12.5, 1.0, p.line, false);
        // Faint dot grid so the stage reads as a desktop.
        let mut gy = sy + 18.0;
        while gy < sy + sh - 8.0 {
            let mut gx = sx + 18.0;
            while gx < sx + sw - 8.0 {
                r.fill_circle(gx, gy, 1.1, p.ov(0.055));
                gx += 26.0;
            }
            gy += 26.0;
        }

        let body = match app.settings.island_color {
            Some(hex) => Color::rgb(hex),
            None => {
                if p.light {
                    Color::rgb(0xFFFFFF)
                } else {
                    Color::rgb(0x161618)
                }
            }
        };
        let body_light = luminance(body.to_hex()) > 0.55;
        let fg = if body_light {
            Color::rgba(0x000000, 0.82)
        } else {
            Color::rgba(0xFFFFFF, 0.92)
        };
        let sub = if body_light {
            Color::rgba(0x000000, 0.48)
        } else {
            Color::rgba(0xFFFFFF, 0.52)
        };
        let accent = p.accent;

        let t = self.preview_t.clamp(0.0, 1.0);
        let base_w = 236.0;
        let open_w = base_w + (452.0 - base_w) * t;
        let island_h = 38.0;
        let iy = sy + 22.0;

        if t > 0.01 {
            let ph = 10.0 + 142.0 * t;
            let px = sx + (sw - open_w) / 2.0;
            let py = iy + island_h;
            let shell = body.with_a(0.55 + 0.45 * t);
            r.fill_rrect(px, py, open_w, ph, 22.0, shell);
            r.stroke_rrect(
                px + 0.5,
                py + 0.5,
                open_w - 1.0,
                ph - 1.0,
                21.5,
                1.0,
                Color::rgba(0xFFFFFF, if body_light { 0.12 } else { 0.10 }),
                false,
            );
            if t > 0.45 {
                let a = ((t - 0.45) / 0.55).clamp(0.0, 1.0);
                let inner = px + 18.0;
                let inner_w = open_w - 36.0;
                // Little page switcher.
                for i in 0..5 {
                    let pip_w = 54.0;
                    let pxp = inner + i as f32 * (pip_w + 6.0);
                    let active = i == 0;
                    r.fill_rrect(
                        pxp,
                        py + 12.0,
                        pip_w,
                        20.0,
                        10.0,
                        if active {
                            accent.with_a(0.20 * a)
                        } else {
                            Color::rgba(0xFFFFFF, 0.05 * a)
                        },
                    );
                    r.fill_circle(
                        pxp + 12.0,
                        py + 22.0,
                        2.0,
                        if active {
                            accent.with_a(a)
                        } else if body_light {
                            Color::rgba(0x000000, 0.25 * a)
                        } else {
                            Color::rgba(0xFFFFFF, 0.22 * a)
                        },
                    );
                    r.fill_rrect(
                        pxp + 19.0,
                        py + 20.5,
                        pip_w - 28.0,
                        3.0,
                        1.5,
                        if active {
                            accent.with_a(0.6 * a)
                        } else if body_light {
                            Color::rgba(0x000000, 0.15 * a)
                        } else {
                            Color::rgba(0xFFFFFF, 0.14 * a)
                        },
                    );
                }
                // Now-playing card.
                let card_y = py + 42.0;
                let card_h = 56.0;
                r.fill_rrect(
                    inner,
                    card_y,
                    inner_w,
                    card_h,
                    12.0,
                    if body_light {
                        Color::rgba(0x000000, 0.04 * a)
                    } else {
                        Color::rgba(0xFFFFFF, 0.045 * a)
                    },
                );
                let cover = 42.0;
                r.push_round_clip(inner + 7.0, card_y + 7.0, cover, cover, 9.0, a);
                r.fill_lgradient(
                    inner + 7.0,
                    card_y + 7.0,
                    cover,
                    cover,
                    inner + 7.0,
                    card_y + 7.0,
                    inner + 7.0 + cover,
                    card_y + 7.0 + cover,
                    &[
                        (0.0, accent.with_a(a)),
                        (1.0, accent.mul_a(0.4)),
                    ],
                );
                r.fill_circle(
                    inner + 7.0 + cover / 2.0,
                    card_y + 7.0 + cover / 2.0,
                    5.0,
                    Color::rgba(0x000000, 0.25 * a),
                );
                r.pop_round_clip();
                r.text(
                    "Mellow Bar",
                    inner + 60.0,
                    card_y + 11.0,
                    inner_w - 150.0,
                    16.0,
                    9.6,
                    600,
                    Align::Left,
                    fg.with_a(a),
                );
                r.text(
                    "Nils Frahm — Says",
                    inner + 60.0,
                    card_y + 28.0,
                    inner_w - 150.0,
                    15.0,
                    8.2,
                    450,
                    Align::Left,
                    sub.with_a(a),
                );
                // Progress + controls.
                r.fill_rrect(
                    inner + 60.0,
                    card_y + 45.0,
                    inner_w - 150.0,
                    3.0,
                    1.5,
                    if body_light {
                        Color::rgba(0x000000, 0.10 * a)
                    } else {
                        Color::rgba(0xFFFFFF, 0.10 * a)
                    },
                );
                r.fill_rrect(
                    inner + 60.0,
                    card_y + 45.0,
                    (inner_w - 150.0) * 0.38,
                    3.0,
                    1.5,
                    accent.with_a(a),
                );
                let play_x = inner + inner_w - 46.0;
                r.fill_circle(play_x, card_y + card_h / 2.0, 15.0, accent.with_a(a));
                let g = r.path(|b| {
                    b.m(play_x - 3.0, card_y + card_h / 2.0 - 6.0);
                    b.l(play_x + 6.0, card_y + card_h / 2.0);
                    b.l(play_x - 3.0, card_y + card_h / 2.0 + 6.0);
                    b.close();
                });
                if let Ok(g) = g {
                    r.fill_path(&g, on_accent(accent).with_a(a));
                }
                r.fill_circle(
                    inner + inner_w - 84.0,
                    card_y + card_h / 2.0,
                    10.0,
                    if body_light {
                        Color::rgba(0x000000, 0.06 * a)
                    } else {
                        Color::rgba(0xFFFFFF, 0.07 * a)
                    },
                );
                // Equalizer strips at the bottom edge of the card.
                for i in 0..18 {
                    let bh = 3.0 + ((i * 7) % 9) as f32;
                    r.fill_rrect(
                        inner + i as f32 * 9.0,
                        py + ph - 16.0 - bh,
                        3.0,
                        bh,
                        1.5,
                        accent.with_a(0.22 * a),
                    );
                }
            }
        }

        // The island itself stays on top so the panel never hides its edge.
        let left = sx + (sw - base_w) / 2.0;
        let corners = match app.settings.shape {
            IslandShape::Capsule => (island_h / 2.0, island_h / 2.0, island_h / 2.0, island_h / 2.0),
            IslandShape::Notch => (0.0, 0.0, island_h / 2.0, island_h / 2.0),
        };
        r.fill_rrect_corners(
            left,
            iy,
            base_w,
            island_h,
            corners.0,
            corners.1,
            corners.2,
            corners.3,
            body,
        );
        r.stroke_rrect(
            left + 0.5,
            iy + 0.5,
            base_w - 1.0,
            island_h - 1.0,
            island_h / 2.0 - 0.5,
            1.0,
            Color::rgba(0xFFFFFF, if body_light { 0.35 } else { 0.075 }),
            false,
        );
        if app.settings.skin == IslandSkin::Liquid {
            r.fill_ellipse(
                left + base_w / 2.0,
                iy + island_h / 2.0,
                base_w / 2.0 + 4.0,
                island_h / 2.0 + 3.0,
                accent.with_a(0.10),
            );
        }
        // Album square.
        let cover = 26.0;
        let cxx = left + 7.0;
        let cyy = iy + (island_h - cover) / 2.0;
        r.fill_rrect(cxx, cyy, cover, cover, 7.0, accent);
        r.fill_circle(cxx + 8.0, cyy + 8.0, 3.0, Color::rgba(0xFFFFFF, 0.32));
        r.text(
            "Mellow Bar",
            cxx + cover + 9.0,
            iy + 7.0,
            base_w - 130.0,
            15.0,
            9.6,
            600,
            Align::Left,
            fg,
        );
        r.text(
            "Nils Frahm — Says",
            cxx + cover + 9.0,
            iy + 22.0,
            base_w - 130.0,
            13.0,
            7.8,
            450,
            Align::Left,
            sub,
        );
        let mut bx = left + base_w - 76.0;
        for (i, bh) in [5.0f32, 10.0, 7.0, 13.0, 8.0].iter().enumerate() {
            let x0 = bx + i as f32 * 5.0;
            r.fill_rrect(
                x0,
                iy + island_h / 2.0 - bh / 2.0,
                2.6,
                *bh,
                1.3,
                accent.with_a(0.85),
            );
        }
        bx += 30.0;
        if app.settings.clock_in_island {
            r.text(
                "12:40",
                left + base_w - 84.0,
                iy + 10.0,
                60.0,
                16.0,
                8.6,
                600,
                Align::Right,
                fg,
            );
        }
        let _ = &mut bx;

        y + h + GAP
    }
}

impl SettingsUi {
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
            "Прозрачность, масштаб интерфейса, ширина и эквалайзер.",
        );
        self.sep(r, p, x, cy, w);
        cy = self.slider_row(
            r,
            p,
            x,
            cy,
            w,
            "Прозрачность",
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
        let h = 62.0 + list_h + 44.0 + 10.0;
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
        let bw = w - 40.0;
        self.button(
            r,
            p,
            bx,
            cy + 6.0,
            bw,
            32.0,
            "Добавить программу…",
            Hit::PickOpen,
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
        // Accent glow behind the mark.
        r.fill_ellipse(
            x + 82.0,
            y + 84.0,
            54.0,
            38.0,
            p.accent.with_a(0.16),
        );
        r.fill_rrect(x + 42.0, y + 66.0, 78.0, 38.0, 19.0, p.accent);
        for (i, bh) in [7.0f32, 12.0, 9.0, 15.0, 10.0].iter().enumerate() {
            r.fill_rrect(
                x + 62.0 + i as f32 * 9.0,
                y + 85.0 - bh / 2.0,
                3.2,
                *bh,
                1.6,
                on_accent(p.accent).mul_a(0.75),
            );
        }
        r.text(
            "MellowBar",
            x + 142.0,
            y + 60.0,
            340.0,
            40.0,
            27.0,
            700,
            Align::Left,
            p.text,
        );
        let vw = r.text_width("MellowBar", 27.0, 700);
        let pill_x = x + 142.0 + vw + 14.0;
        r.fill_rrect(pill_x, y + 70.0, 72.0, 22.0, 11.0, p.ov(0.07));
        r.text(
            &format!("v{}", update::VERSION),
            pill_x,
            y + 75.0,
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
            y + 120.0,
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
            "MIT — используйте, меняйте и распространяйте.",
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
            // The list is clipped, so hits are registered only inside it.
            self.hits.push((hit, Rect::new(lx + 8.0, ry, lw - 16.0, 30.0)));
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

