// Application state, input handling and animation.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::media::{self, Cmd, Media, Snapshot};
use crate::render::Color;
use crate::discord;
use crate::system::{self, IslandShape, IslandSkin, IslandTheme, MetricsSampler, Settings, TimeFormat};
use crate::ai;
use crate::agent;
use crate::update;
use crate::weather;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

pub const WIN_W: f32 = 500.0;
pub const WIN_H: f32 = 214.0;
pub const PAD_TOP: f32 = 13.0;
pub const PILL_W: f32 = 126.0;
pub const PILL_MEDIA_W: f32 = 192.0;
pub const PILL_H: f32 = 32.0;
/// Compact spectrum in the collapsed capsule: six thin bars, like the
/// reference screenshot. Heights come only from real loudness, never a wave.
pub const EQ_BARS: usize = 6;
pub const EQ_BW: f32 = 2.4;
pub const EQ_GAP: f32 = 2.6;
pub const EQ_W: f32 = EQ_BARS as f32 * EQ_BW + (EQ_BARS as f32 - 1.0) * EQ_GAP;
/// Tallest a collapsed-island bar can get.
pub const EQ_MAX_H: f32 = 14.0;
/// Resting height of each bar. The uneven silhouette reads as a spectrum even
/// though Windows exposes only one loudness value.
const EQ_IDLE: [f32; EQ_BARS] = [3.0, 3.6, 2.8, 4.0, 3.2, 2.8];
/// How much of the available height each bar uses at full loudness.
const EQ_REACH: [f32; EQ_BARS] = [0.70, 0.90, 1.00, 0.95, 0.85, 0.65];
/// Per-bar attack and decay rates. The very fast attack makes beats snap the
/// bars up; the slower release lets them fall back visibly.
const EQ_ATTACK: [f32; EQ_BARS] = [80.0, 95.0, 110.0, 100.0, 90.0, 75.0];
const EQ_DECAY: [f32; EQ_BARS] = [9.0, 11.0, 13.0, 12.0, 10.0, 8.0];
/// Band amplitude that maps to a full-height group. Calibrated against real
/// SoundCloud playback: the bass band peaks around 13 during a hit and sits
/// near 1 during a quiet passage.
const SPEC_FULL: f32 = 7.0;
/// Visual tilt in dB so the quiet treble bands still lift off the baseline.
const BAND_TILT_DB: [f32; EQ_BARS] = [0.0, 0.0, 3.0, 6.0, 9.0, 12.0];
/// The toast capsule is fitted to its text between these bounds.
pub const TOAST_MIN_W: f32 = 120.0;
pub const TOAST_MAX_W: f32 = 300.0;
pub const PANEL_W: f32 = 460.0;
/// Widest the expanded panel can get with the width slider (160 %).
pub const PANEL_W_MAX: f32 = PANEL_W * 1.6;
/// Widest window we ever present: the widest panel plus room for its shadow.
pub const WIN_W_MAX: f32 = PANEL_W_MAX + 40.0;
pub const PANEL_H: f32 = 176.0;
/// The redesigned player card: large cover, title, progress and a mixer row.
pub const MUSIC_PANEL_H: f32 = 286.0;
/// Extra height of the shortcut dock under the player controls.
pub const MUSIC_DOCK_H: f32 = 60.0;
/// Width of the vertical volume mixer that slides out to the right.
pub const MIXER_W: f32 = 248.0;
/// The clipboard history list gets its own taller page.
pub const CLIP_PANEL_H: f32 = 356.0;
/// The timer page holds the presets plus a custom time/task field.
pub const TIMER_PANEL_H: f32 = 300.0;
/// Notes need a tall editor above a compact toolbar.
pub const NOTES_PANEL_H: f32 = 332.0;
/// The file shelf shows big preview cards, so it needs more height.
pub const FILES_PANEL_H: f32 = 300.0;
/// Three large cards fit into one row; the rest go to the next page.
pub const FILES_PER_PAGE: usize = 3;
/// Metrics: a 2x2 grid of load cards, monitor brightness below.
pub const METRICS_PANEL_H: f32 = 364.0;
/// Weather: blue current card, hourly strip, six detail cards.
pub const WEATHER_PANEL_H: f32 = 370.0;
/// Discord: channel card, call controls and a roomy participant list.
pub const DISCORD_PANEL_H: f32 = 560.0;

/// The metrics page grows with the number of monitors: the brightness block at
/// the bottom holds one full-width row per monitor.
pub fn metrics_panel_h(monitors: usize) -> f32 {
    let rows = monitors.max(1) as f32;
    288.0 + rows * 38.0
}
/// The settings page needs much more room than a normal tab.
pub const SETTINGS_PANEL_H: f32 = 430.0;
/// The assistant chat opens with room for a real conversation, not just a
/// couple of bubbles. The grip under the input can make it even taller.
pub const CHAT_PANEL_H: f32 = 480.0;
/// The chat can be pulled down with the grip under its input row, but the
/// other tabs keep their own fixed heights.
pub const CHAT_PANEL_MIN_H: f32 = 320.0;
pub const CHAT_PANEL_MAX_H: f32 = 620.0;
/// Height of the notification capsule (two lines of text).
pub const TOAST_H: f32 = 42.0;
/// Space reserved below the panel for its soft shadow.
pub const SHADOW_MARGIN: f32 = 18.0;
/// Largest window we ever present (the resizable chat + top offset + shadow).
pub const WIN_H_MAX: f32 = CHAT_PANEL_MAX_H + PAD_TOP + SHADOW_MARGIN + 6.0;
/// Seconds the first-run welcome card stays on screen before it melts into
/// the collapsed island.
pub const WELCOME_DURATION: f32 = 3.8;
/// History entries for screenshots start with this (a control character, so a
/// normal copied text can never collide with it).
pub const CLIP_IMAGE_PREFIX: &str = "\u{1}img:";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Music,
    Timer,
    Clip,
    Notes,
    Files,
    Metrics,
    Weather,
    Chat,
    Discord,
    Settings,
}

impl Tab {
    pub const TABS: [Tab; 9] = [
        Tab::Music,
        Tab::Timer,
        Tab::Clip,
        Tab::Notes,
        Tab::Files,
        Tab::Metrics,
        Tab::Weather,
        Tab::Chat,
        Tab::Discord,
    ];
    pub fn index(self) -> usize {
        match self {
            Tab::Music => 0,
            Tab::Timer => 1,
            Tab::Clip => 2,
            Tab::Notes => 3,
            Tab::Files => 4,
            Tab::Metrics => 5,
            Tab::Weather => 6,
            Tab::Chat => 7,
            Tab::Discord => 8,
            Tab::Settings => 9,
        }
    }
    /// Whether this tab is disabled in the appearance settings. The gear page
    /// is never hideable, otherwise the toggle could not be reached again.
    pub fn is_hidden(self, mask: u32) -> bool {
        self != Tab::Settings && mask & (1u32 << self.index()) != 0
    }
}

/// Categories inside the settings page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SettingsSection {
    General,
    Appearance,
    Ai,
    Updates,
}

/// Text fields on the AI settings page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AiField {
    Base,
    Key,
    Model,
    Workspace,
    System,
    /// Nickname on the welcome screen; lives on the Appearance page.
    Nickname,
    /// Discord application id used for the real voice feed.
    DiscordId,
}

pub use crate::ai::{ChatMsg, ChatRole, ToolCall};

/// Vertical scroll areas with a draggable thumb. Chat keeps its own pair of
/// flags because it also drives a resize grip.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScrollArea {
    Settings,
    Clip,
    Notes,
    Picker,
    Discord,
    Ai,
}

impl ScrollArea {
    pub(crate) fn idx(self) -> usize {
        match self {
            Self::Settings => 0,
            Self::Clip => 1,
            Self::Notes => 2,
            Self::Picker => 3,
            Self::Discord => 4,
            Self::Ai => 5,
        }
    }
}

/// Which volume slider the mixer is currently changing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MixerTarget {
    /// Master output volume of the default headphones/speakers.
    Master,
    /// Per-process session volume.
    App(u32),
}

/// Which small icon the collapsed notification capsule shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ToastKind {
    Timer,
    Check,
    Keyboard,
    Download,
    /// "Вышло обновление" — clicking the capsule opens the update card.
    Update,
}

/// Text field that currently owns the caret, used by the shared editing keys.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EditTarget {
    Timer,
    Note,
    Chat,
    Ai,
    Weather,
}

/// Caret plus selection anchor as char indices into the field text. When
/// `anchor == caret` the selection is empty.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Sel {
    pub caret: usize,
    pub anchor: usize,
}

impl Default for Sel {
    fn default() -> Self {
        Self { caret: 0, anchor: 0 }
    }
}

/// Mouse selection inside the conversation: which message, and the character
/// range (anchor is where the drag started, caret follows the pointer).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ChatSel {
    pub msg: usize,
    pub anchor: usize,
    pub caret: usize,
}

impl ChatSel {
    pub fn range(&self) -> (usize, usize) {
        if self.anchor <= self.caret {
            (self.anchor, self.caret)
        } else {
            (self.caret, self.anchor)
        }
    }
}

impl Sel {
    pub fn at(pos: usize) -> Self {
        Self { caret: pos, anchor: pos }
    }
    pub fn range(&self) -> (usize, usize) {
        (self.caret.min(self.anchor), self.caret.max(self.anchor))
    }
    pub fn is_empty(&self) -> bool {
        self.caret == self.anchor
    }
    pub fn place(&mut self, pos: usize, extend: bool) {
        self.caret = pos;
        if !extend {
            self.anchor = pos;
        }
    }
    pub fn select_all(&mut self, len: usize) {
        self.anchor = 0;
        self.caret = len;
    }
}

fn char_len(s: &str) -> usize {
    s.chars().count()
}

fn byte_at(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

/// Index of the character before `idx`, in char units (the same units used by
/// `Sel`). `Sel` cannot be a byte offset: a Cyrillic letter is two UTF-8 bytes
/// but one char, and mixing the two silently deleted nothing at the end of a
/// Russian string.
fn prev_char(_s: &str, idx: usize) -> usize {
    idx.saturating_sub(1)
}

fn replace_range(s: &mut String, sel: Sel, text: &str) -> usize {
    let (a, b) = sel.range();
    let sb = byte_at(s, a);
    let eb = byte_at(s, b);
    s.replace_range(sb..eb, text);
    a + char_len(text)
}

fn delete_range(s: &mut String, sel: Sel) -> (usize, String) {
    let (a, b) = sel.range();
    let sb = byte_at(s, a);
    let eb = byte_at(s, b);
    let removed = s[sb..eb].to_string();
    s.replace_range(sb..eb, "");
    (a, removed)
}

/// Maps a pointer y to a 0..1 volume on a vertical fader (full at the top).
fn fader_value(top: f32, height: f32, y: f32) -> f32 {
    (1.0 - (y - top) / height.max(1.0)).clamp(0.0, 1.0)
}

/// Backspace: remove the selection, or the character just before the caret.
/// Kept in one place so every editable field behaves identically (and so the
/// char-index handling is covered by a single test).
fn backspace_sel(s: &mut String, sel: Sel) -> Sel {
    if sel.is_empty() {
        let prev = prev_char(s, sel.caret);
        delete_range(
            s,
            Sel {
                caret: prev,
                anchor: sel.caret,
            },
        );
        Sel::at(prev)
    } else {
        let (at, _) = delete_range(s, sel);
        Sel::at(at)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    Tab(Tab),
    PlayPause,
    Prev,
    Next,
    Seek,
    Chat,
    TimerAdd(u32),
    TimerCancel,
    /// Clicking the "own time and task" text field.
    TimerInput,
    /// The little "Старт" button inside that field.
    TimerStart,
    /// Copy the N-th entry of the clipboard history back to the clipboard.
    CopyHist(usize),
    /// Forget the whole clipboard history.
    ClearClip,
    /// One of the files recently dropped onto the island.
    FileRow(usize),
    /// Remove one of those files from the shelf (the file on disk is untouched).
    FileDelete(usize),
    /// Previous / next page of the file shelf.
    FilePrev,
    FileNext,
    /// Clear the whole shelf (files on disk stay untouched).
    FileClear,
    /// Start dragging all shelved files out in one go.
    FileDragAll,
    /// Brightness slider of one connected monitor.
    Brightness(usize),
    /// Editable city name on the weather page.
    WeatherInput,
    /// Reload the weather forecast.
    WeatherRefresh,
    /// Switch the forecast strip between hourly and weekly.
    WeatherWeek(bool),
    /// Start a new note.
    NoteNew,
    /// Select a note pill.
    NotePick(usize),
    /// Focus the note editor.
    NoteEditor,
    /// Create a 30-minute reminder from the current note.
    NoteRemind,
    /// Delete the current note file.
    NoteDelete,
    /// Equalizer reaction-strength slider.
    EqGain,
    /// Interface scale slider (80..=200 %).
    UiScale,
    /// Expanded island width slider (100..=160 %).
    IslandWidth,
    ToggleAutostart,
    ToggleHideGames,
    /// "Прятать" (true) / "Оставлять" (false) for the selected-app list.
    SetAppsHide(bool),
    RemoveApp(usize),
    OpenAppPicker,
    AddBrowsers,
    PickerPick(usize),
    PickerDone,
    SetShape(IslandShape),
    SetSkin(IslandSkin),
    SetTheme(IslandTheme),
    SetColor(Option<u32>),
    /// Pick one of the accent presets (RGB hex).
    SetAccent(u32),
    /// Free hue strip for a custom accent.
    AccentHue,
    /// Island background opacity slider.
    IslandOpacity,
    SetSettingsSection(SettingsSection),
    SetAiMode(crate::system::AiMode),
    AiField(AiField),
    ToggleAiAgent,
    ToggleAiConfirm,
    /// Focus the chat input.
    ChatInput,
    /// Send the typed chat message.
    ChatSend,
    /// Start a fresh conversation.
    ChatNew,
    /// Open the saved-conversation list.
    ChatHistory,
    /// Load a saved conversation by index into `chats`.
    ChatPick(usize),
    /// Delete a saved conversation by index.
    ChatDelete(usize),
    /// Close the conversation list.
    ChatHistoryClose,
    /// Approve the pending tool call.
    ApprovalAllow,
    /// Reject the pending tool call.
    ApprovalDeny,
    /// Jump to "Настройки → ИИ".
    ChatConfig,
    /// Drag the bottom grip to resize only the chat page.
    ChatResize,
    /// Drag the messages scrollbar.
    ChatScroll,
    /// Drag the saved-conversations scrollbar.
    ChatHistoryScroll,
    /// Drag the scrollbar of a page (settings, clipboard, notes, picker…).
    Scrollbar(ScrollArea),
    /// Copy the whole assistant reply.
    ChatCopy(usize),
    /// Drag-select text inside a chat bubble.
    ChatText(usize),
    /// Open the folder of the finished download in Explorer.
    ToastOpenFolder,
    /// Install the release found by the update check.
    UpdateNow,
    /// Ask GitHub again for the newest release.
    UpdateCheck,
    /// Open the release page in the browser.
    UpdatePage,
    /// Click on the "update available" capsule.
    UpdateToast,
    /// Open or close the app/headphone volume mixer.
    MixerToggle,
    /// Drag one volume slider inside the mixer.
    MixerSlider(MixerTarget),
    /// Hovering the icon above one mixer column (shows the app name).
    MixerHover(MixerTarget),
    /// Toggle our microphone in the Discord voice channel.
    DiscordMic,
    /// Toggle deafen in the Discord voice channel.
    DiscordDeafen,
    /// Join the last voice channel again / leave the current call.
    DiscordVoice,
    /// Focus Discord so the user can start a screen share.
    DiscordShare,
    /// Focus Discord so the user can turn the camera on.
    DiscordCamera,
    /// Apply the application id typed into the Discord page and sign in.
    DiscordConnect,
    /// Open the Discord developer applications page.
    DiscordPortal,
    /// Open this application's OAuth2 settings (redirect URIs).
    DiscordOAuth,
    /// Copy the redirect URI the portal asks for.
    DiscordCopyRedirect,
    /// Forget the stored Discord token.
    DiscordSignOut,
    /// Open / close the Discord connection settings on the Discord page.
    DiscordGear,
    ToggleWelcome,
    ToggleClock,
    ToggleClockSeconds,
    SetTimeFormat(TimeFormat),
    ToggleBattery,
    ToggleIdleDots,
    /// Snowfall on the expanded island (Appearance → holiday block).
    ToggleNewYearSnow,
    /// Coloured lights around the island edge.
    ToggleNewYearGarland,
    /// Enable or disable one of the tabs in the expanded island.
    ToggleTab(Tab),
    /// Launch one of the shortcuts pinned under the music player.
    DockOpen(usize),
    /// Remove one pinned shortcut (the small × shown on hover).
    DockRemove(usize),
    /// Pick new shortcuts with the Windows file dialog.
    DockAdd,
    /// Show or hide the shortcut dock (Appearance setting).
    ToggleDock,
    OpenDelay,
    CloseDelay,
    Quit,
    Close,
}

#[derive(Clone, Copy, Debug)]
pub struct Rect4 {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect4 {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x <= self.x + self.w && y <= self.y + self.h
    }
    pub fn cx(&self) -> f32 {
        self.x + self.w / 2.0
    }
    pub fn cy(&self) -> f32 {
        self.y + self.h / 2.0
    }
}

pub struct App {
    pub hwnd: windows::Win32::Foundation::HWND,
    pub t: f32,
    tv: f32,
    pub c: f32,
    cv: f32,
    pub toast_a: f32,
    toast_v: f32,
    pub expanded: bool,
    pub mouse_in: bool,
    pub leave_at: Option<Instant>,
    /// A modal shell dialog (shortcut picker) is open; don't auto-collapse.
    pub dialog_open: bool,
    /// When the cursor first entered the collapsed island, used by the
    /// configurable open delay.
    hover_since: Option<Instant>,
    pub tab: Tab,
    pub hover: Option<Hit>,
    pub press: Option<Hit>,
    pub hits: Vec<(Hit, Rect4)>,
    pub media: Media,
    pub snap: Snapshot,
    snap_version: u64,
    pub privacy: (bool, bool),
    next_privacy: Instant,
    /// Executable currently using the microphone, if any.
    pub mic_app: Option<String>,
    /// Keyboard layout of the foreground window (EN, RU, ...).
    pub keyboard_layout: String,
    next_layout: Instant,
    pub vpn: system::VpnMonitor,
    pub vpn_country: Option<String>,
    pub vpn_active: bool,
    next_vpn: Instant,
    pub sampler: MetricsSampler,
    next_metrics: Instant,
    /// Connected monitors and their backlight level, refreshed at startup.
    pub monitors: Vec<system::BrightnessMonitor>,
    /// Slider track of each monitor on the metrics page, for drag mapping.
    pub brightness_sliders: Vec<(usize, Rect4)>,
    brightness_set_at: Instant,
    /// Live weather for the Weather tab; fetched off the UI thread.
    pub weather: Option<weather::Weather>,
    pub weather_loading: bool,
    pub weather_error: Option<String>,
    weather_rx: Option<std::sync::mpsc::Receiver<Result<weather::Weather, String>>>,
    /// Next automatic refresh (or first fetch) time.
    weather_next: Instant,
    /// City the current forecast belongs to, so edits trigger a reload.
    weather_city_req: String,
    pub weather_focused: bool,
    pub weather_edit: Sel,
    pub weather_scroll_x: f32,
    /// Weekly instead of hourly in the forecast strip.
    pub weather_week: bool,
    /// Forces a repaint for the spinner and the relative "обновлено" label.
    weather_redraw: Instant,
    /// Discord voice feed over the local RPC pipe.
    pub discord: discord::Handle,
    pub discord_snap: discord::Snapshot,
    /// The gear on the Discord card folds the page into connection settings.
    pub discord_settings: bool,
    next_discord: Instant,
    /// Downloaded Discord avatar bytes, keyed by CDN URL. `None` marks a
    /// failed download so it is not retried every frame.
    pub avatar_bytes: std::collections::HashMap<String, Option<Vec<u8>>>,
    avatar_pending: std::collections::HashSet<String>,
    avatar_rx: std::sync::mpsc::Receiver<(String, Option<Vec<u8>>)>,
    avatar_tx: std::sync::mpsc::Sender<(String, Option<Vec<u8>>)>,
    pub clipboard_text: String,
    pub clipboard_time: Option<Instant>,
    /// Everything copied during this session, newest first.
    pub clip_history: Vec<(String, SystemTime)>,
    pub clip_scroll: f32,
    /// Wheel input goes here; `clip_scroll` eases towards it like settings.
    pub clip_scroll_target: f32,
    pub clip_max_scroll: f32,
    /// Ignore the bitmap notification caused by restoring an old screenshot.
    pub clip_ignore_image: bool,
    pub toast_until: Option<Instant>,
    pub toast_text: String,
    /// Optional second line of the notification capsule.
    pub toast_sub: String,
    pub toast_kind: ToastKind,
    /// Width of the toast capsule, measured from the text each frame.
    pub toast_w: f32,
    /// File opened by the folder button on a download toast.
    pub toast_path: Option<String>,
    download_watch: system::DownloadWatcher,
    download_queue: std::collections::VecDeque<system::DownloadedFile>,
    /// Latest release reported by GitHub; drives the Updates settings page.
    pub update_state: update::State,
    update_rx: Option<std::sync::mpsc::Receiver<update::Event>>,
    update_install_rx: Option<std::sync::mpsc::Receiver<Result<(), String>>>,
    /// Next automatic check: shortly after launch, then every few hours.
    next_update_check: Instant,
    /// Release tag already announced with a toast, so it is not repeated.
    update_notified: Option<String>,
    /// While set, moving over the island does not re-open it (timer alert).
    pub suppress_expand_until: Option<Instant>,
    /// Native tray notification to show, consumed by the main loop.
    pub pending_notification: Option<(String, String)>,
    /// Path queued for `ShellExecuteW`; opened from the main loop instead of
    /// inside the wndproc, so shell focus changes cannot re-enter our state.
    pub pending_open: Option<String>,
    /// File to reveal in Explorer (folder opens, file selected) from the
    /// download card's folder button.
    pub pending_reveal: Option<String>,
    pub files: Vec<String>,
    /// Set while the left button is held on a file row; holds the row index and
    /// the press position so a real drag can begin once the pointer moves.
    pub file_drag: Option<(usize, f32, f32)>,
    /// Index of the three-card page shown by the file shelf.
    pub file_page: usize,
    last_file_click: Option<(usize, Instant)>,
    /// Notes loaded from disk; the selected one is edited in place.
    pub notes: Vec<system::Note>,
    pub note_sel: usize,
    pub note_focused: bool,
    pub note_scroll: f32,
    pub note_max_scroll: f32,
    /// Follow the caret while typing (cleared when the user scrolls manually).
    pub note_follow: bool,
    pub note_edit: Sel,
    /// Horizontal scroll offset of the note pill row when there are many notes.
    pub note_pills_offset: f32,
    pub note_pills_max: f32,
    pub note_pills_rect: Rect4,
    pub timer_end: Option<Instant>,
    pub timer_total: f64,
    /// Task text for a custom timer ("23:00 Постирать вещи").
    pub timer_task: Option<String>,
    /// Clock time a custom timer was created for, used in labels/notifications.
    pub timer_clock: Option<(u32, u32)>,
    /// Current contents of the custom timer field.
    pub timer_input: String,
    pub timer_input_focused: bool,
    pub timer_input_error: bool,
    pub timer_edit: Sel,
    pub timer_scroll_x: f32,
    /// Latched while the left button drags inside a text field.
    pub text_drag: Option<EditTarget>,
    /// A caret placement requested by the mouse, resolved inside the next draw
    /// where the text layout and field geometry are known.
    pub pending_caret: Option<(EditTarget, f32, f32, bool)>,
    pub settings: Settings,
    pub settings_section: SettingsSection,
    /// Set by the gear / AI settings shortcut. The main loop turns it into the
    /// detached settings window and clears the field.
    pub settings_request: Option<SettingsSection>,
    /// Which AI settings text field currently has the keyboard.
    pub ai_focus: Option<AiField>,
    pub ai_edit: Sel,
    pub ai_scroll_x: f32,
    /// Vertical scroll inside the wrapped prompt / workspace editors.
    pub ai_scroll_y: f32,
    /// Max vertical scroll measured by the last draw of a focused AI field.
    pub ai_scroll_max: f32,
    /// Assistant conversation shown in the Chat tab.
    pub chat: Vec<ChatMsg>,
    /// Every saved conversation, newest first.
    pub chats: Vec<system::Chat>,
    /// Id of the conversation in `chat`; 0 means it is not saved yet.
    pub chat_id: u64,
    pub chat_title: String,
    pub chat_input: String,
    pub chat_focused: bool,
    pub chat_scroll: f32,
    /// Wheel input goes here; `chat_scroll` eases towards it every frame.
    pub chat_scroll_target: f32,
    pub chat_max_scroll: f32,
    pub chat_follow: bool,
    pub chat_edit: Sel,
    pub chat_scroll_x: f32,
    /// Track and thumb geometry of the message scrollbar, for mouse dragging.
    pub chat_scroll_rect: Rect4,
    pub chat_scroll_thumb: f32,
    pub chat_scroll_drag: bool,
    /// Same for the saved-conversations list.
    pub chat_hist_rect: Rect4,
    pub chat_hist_thumb: f32,
    pub chat_hist_drag: bool,
    pub chat_hist_scroll_target: f32,
    /// Message whose copy button was pressed, plus when the check should fade.
    pub chat_copied: Option<(usize, Instant)>,
    /// Drag selection inside the conversation, so any reply can be copied.
    pub chat_sel: Option<ChatSel>,
    pub chat_sel_pending: Option<(usize, f32, f32, bool)>,
    pub chat_selecting: bool,
    /// Remembered height of the chat panel while dragging the bottom grip.
    pub chat_panel_h: f32,
    chat_resize_from: Option<(f32, f32)>,
    /// Music-page volume mixer: open state, active app sessions and the
    /// geometry of each slider so a drag can be mapped back to a value.
    pub mixer_open: bool,
    pub mixer_apps: Vec<system::AudioApp>,
    pub mixer_master: Option<f32>,
    pub mixer_sliders: Vec<(MixerTarget, Rect4)>,
    mixer_refresh_at: Instant,
    mixer_applied_at: Instant,
    /// 0..1 slide-out progress of the mixer card to the right.
    pub mixer_t: f32,
    /// Per-column hover ease, so icons grow and names fade smoothly.
    pub mixer_glow: Vec<(MixerTarget, f32)>,
    /// First-run welcome card: elapsed seconds and whether it is on screen.
    pub welcome_active: bool,
    pub welcome_t: f32,
    agent_rx: Option<std::sync::mpsc::Receiver<agent::Event>>,
    approvals_tx: Option<std::sync::mpsc::Sender<bool>>,
    agent_cancel: Option<Arc<AtomicBool>>,
    agent_chat_id: u64,
    /// Tool call waiting for the user's allow/deny click.
    pub pending_approval: Option<agent::Approval>,
    pub chat_history_open: bool,
    pub chat_hist_scroll: f32,
    pub chat_hist_max_scroll: f32,
    pub chat_pending: bool,
    pub chat_error: Option<String>,
    next_chat_anim: Instant,
    /// Current target height of the expanded panel (settings grows downward).
    pub panel_h: f32,
    pub settings_scroll: f32,
    /// Wheel input goes here; `settings_scroll` eases towards it.
    pub settings_scroll_target: f32,
    pub settings_max_scroll: f32,
    /// Scrollbar currently grabbed with the mouse, if any.
    pub scroll_drag: Option<ScrollArea>,
    /// Track geometry and thumb height captured by the last draw, per area.
    pub(crate) scroll_geoms: [Option<(Rect4, f32)>; 6],
    /// Scroll offset and wheel target for the Discord participant list.
    pub discord_scroll: f32,
    pub discord_scroll_target: f32,
    pub discord_max_scroll: f32,
    /// Visible participant area, used to route the mouse wheel.
    pub discord_list_rect: Rect4,
    pub picker: Option<Vec<String>>,
    pub picker_scroll: f32,
    pub picker_max_scroll: f32,
    pub system_light: bool,
    /// Windows clock preference, refreshed periodically.
    pub clock_24: bool,
    pub battery: Option<system::BatteryStatus>,
    next_battery: Instant,
    pub hide_for_app: bool,
    next_hide_check: Instant,
    next_theme_check: Instant,
    pub scale: f32,
    /// Interface scale currently baked into `scale` (percent), used to apply
    /// slider changes without stacking the ratios.
    ui_scale_applied: u32,
    /// True while the window is actually off screen (after the fade finished).
    pub hidden: bool,
    /// Where the visibility animation is heading: hidden when true.
    pub hide_target: bool,
    /// Global opacity of the island, 0..1, used while fading in/out.
    pub fade: f32,
    pub dirty: bool,
    pub bars: f32,
    pub eq: [f32; EQ_BARS],
    /// Current equalizer hue/saturation/value, animated toward `eq_target`.
    pub eq_h: f32,
    pub eq_s: f32,
    pub eq_v: f32,
    pub eq_target: (f32, f32, f32),
    /// Springy deformation for the liquid skin.
    pub liquid: Liquid,
    /// Snowflakes for the holiday overlay, positioned in panel-relative space.
    pub snow: Vec<Snowflake>,
    snow_seed: u32,
    next_snow: Instant,
    last_snow: Instant,
    /// 0 = capsule, 1 = notch. Eased so switching the shape morphs in place.
    pub shape_t: f32,
    /// 0 = static skin, 1 = liquid. Eases the jelly in and out instead of
    /// snapping the deformation on when the skin is picked.
    pub skin_t: f32,
    /// Last known cursor position in logical client coordinates, if any.
    pub pointer: Option<(f32, f32)>,
    next_liq: Instant,
    pub peak: f32,
    /// Slow-decaying reference for the spectrum shape. Normalising each band
    /// against it keeps the bars different from each other without reacting to
    /// the absolute player volume.
    pub eq_ref: f32,
    pub peak_meter: system::PeakMeter,
    pub camera: system::CameraMonitor,
    pub pill_w: f32,
    next_audio: Instant,
    next_eq: Instant,
    next_progress: Instant,
    last: Instant,
    /// Delta time of the latest tick, used by UI-only easing (toggle knobs).
    anim_dt: f32,
    /// Current 0..1 position of every settings switch, keyed by its hit.
    toggle_anims: Vec<(Hit, f32)>,
    pub quit: bool,
    last_timer_sec: i64,
}

pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn smooth01(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Ease `cur` toward `target`; returns true while it is still moving. Used for
/// the shape/skin morphs so they settle exactly on the target.
fn ease_toward(cur: &mut f32, target: f32, dt: f32, rate: f32) -> bool {
    if (*cur - target).abs() <= 0.0005 {
        *cur = target;
        return false;
    }
    let k = 1.0 - (-dt.max(0.0) * rate).exp();
    *cur += (target - *cur) * k;
    if (*cur - target).abs() < 0.001 {
        *cur = target;
    }
    true
}

/// Springy state of the liquid skin. The path builder in `ui.rs` reads these
/// values; `App::liquid_tick` integrates them from the pointer position.
#[derive(Clone, Copy, Debug)]
pub struct Liquid {
    /// Ripple energy, 0..1. Grows while the cursor is near or after a poke.
    pub energy: f32,
    pub phase: f32,
    /// Positive value dents the body inward where the pointer touched it.
    pub poke: f32,
    poke_v: f32,
    /// The pointer is holding the jelly down. While true the dent stays put
    /// instead of springing straight back; releasing it throws a rebound.
    pub held: bool,
    /// Positive value makes the body wider and a little shorter.
    pub squash: f32,
    squash_v: f32,
    /// Vertical stretch driven by the open/close motion, so growing and
    /// collapsing look like the blob is being pulled rather than resized.
    pub stretch: f32,
    stretch_v: f32,
    /// Horizontal shear of the whole body.
    pub tilt: f32,
    tilt_v: f32,
    /// Whole-body lean toward the cursor.
    pub lean_x: f32,
    lean_x_v: f32,
    pub lean_y: f32,
    lean_y_v: f32,
    /// Outward bulge toward a cursor that is close to (but outside) the body.
    pub pull: f32,
    pull_v: f32,
    last_x: f32,
    last_y: f32,
    has_last: bool,
}

impl Default for Liquid {
    fn default() -> Self {
        Self {
            energy: 0.0,
            phase: 0.0,
            poke: 0.0,
            poke_v: 0.0,
            held: false,
            squash: 0.0,
            squash_v: 0.0,
            stretch: 0.0,
            stretch_v: 0.0,
            tilt: 0.0,
            tilt_v: 0.0,
            lean_x: 0.0,
            lean_x_v: 0.0,
            lean_y: 0.0,
            lean_y_v: 0.0,
            pull: 0.0,
            pull_v: 0.0,
            last_x: 0.0,
            last_y: 0.0,
            has_last: false,
        }
    }
}

/// Number of snowflakes in the holiday overlay. Positions are stored in
/// panel-relative coordinates (0..1), so the same flakes follow the island
/// when the page grows or shrinks.
pub const SNOW_FLAKES: usize = 96;

#[derive(Clone, Copy, Debug)]
pub struct Snowflake {
    pub x: f32,
    pub y: f32,
    /// Core radius in logical pixels.
    pub r: f32,
    /// Fall speed in panel heights per second.
    pub vy: f32,
    /// Sideways drift amplitude, in panel widths per second.
    pub sway: f32,
    pub phase: f32,
    pub freq: f32,
    pub alpha: f32,
}

/// Tiny deterministic PRNG for the snow layout and respawns. Keeping it local
/// means the flakes look the same on every launch instead of shuffling.
fn snow_rand(seed: &mut u32) -> f32 {
    *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
    (*seed >> 8) as f32 / 16_777_216.0
}

impl Snowflake {
    fn spawn(seed: &mut u32, top: bool) -> Self {
        let z = snow_rand(seed);
        Self {
            x: snow_rand(seed),
            y: if top {
                -0.02 - 0.05 * snow_rand(seed)
            } else {
                snow_rand(seed)
            },
            r: 0.75 + 1.55 * z * z,
            vy: 0.055 + 0.10 * z,
            sway: 0.004 + 0.012 * snow_rand(seed),
            phase: snow_rand(seed) * 6.283,
            freq: 0.5 + 1.3 * snow_rand(seed),
            alpha: 0.28 + 0.47 * z,
        }
    }
}

fn spring(v: &mut f32, vel: &mut f32, target: f32, k: f32, d: f32, dt: f32) {
    let steps = ((dt / 0.006).ceil() as i32).clamp(1, 8);
    let h = dt / steps as f32;
    for _ in 0..steps {
        let a = -k * (*v - target) - d * *vel;
        *vel += a * h;
        *v += *vel * h;
    }
    if (*v - target).abs() < 0.0005 && vel.abs() < 0.01 {
        *v = target;
        *vel = 0.0;
    }
}

/// Parse the timer field: leading "H:MM"/"HH:MM" plus an optional task.
fn parse_clock_task(s: &str) -> Option<(u32, u32, String)> {
    let s = s.trim();
    let mut it = s.chars().peekable();
    let mut hh = String::new();
    while let Some(c) = it.peek() {
        if c.is_ascii_digit() && hh.len() < 2 {
            hh.push(*c);
            it.next();
        } else {
            break;
        }
    }
    if hh.is_empty() || it.next() != Some(':') {
        return None;
    }
    let mut mm = String::new();
    while let Some(c) = it.peek() {
        if c.is_ascii_digit() && mm.len() < 2 {
            mm.push(*c);
            it.next();
        } else {
            break;
        }
    }
    if mm.len() != 2 {
        return None;
    }
    if let Some(c) = it.peek() {
        if !c.is_whitespace() {
            return None;
        }
    }
    let h: u32 = hh.parse().ok()?;
    let m: u32 = mm.parse().ok()?;
    if h > 23 || m > 59 {
        return None;
    }
    let task = it.collect::<String>().trim().to_string();
    Some((h, m, task))
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn title_from_text(text: &str) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    let mut title: String = line.chars().take(44).collect();
    if line.chars().count() > 44 {
        title.push('…');
    }
    if title.trim().is_empty() {
        "Диалог".to_string()
    } else {
        title
    }
}

/// Keep the API request bounded without cutting a tool result away from the
/// assistant turn that requested it.
fn history_window(chat: &[ChatMsg]) -> Vec<ChatMsg> {
    if chat.len() <= 40 {
        return chat.to_vec();
    }
    let mut start = chat.len() - 40;
    while start < chat.len() && chat[start].role != ChatRole::User {
        start += 1;
    }
    if start >= chat.len() {
        chat.to_vec()
    } else {
        chat[start..].to_vec()
    }
}

impl App {
    pub fn new(scale: f32) -> Self {
        let now = Instant::now();
        let media = media::start();
        let settings = system::load_settings();
        // Start the morph state on the saved shape/skin instead of animating in
        // on every launch.
        let shape_now = if settings.shape == IslandShape::Notch {
            1.0
        } else {
            0.0
        };
        let skin_now = if settings.skin == IslandSkin::Liquid {
            1.0
        } else {
            0.0
        };
        let discord_id = settings.discord_client_id.clone();
    let ui_scale_applied = settings.ui_scale.clamp(80, 200);
        let chat_panel_h = (settings.chat_panel_h as f32)
            .clamp(CHAT_PANEL_MIN_H, CHAT_PANEL_MAX_H);
        // The greeting plays on every launch of the executable. `welcome_seen`
    // is kept for settings compatibility and for the replay button.
    let welcome_active = true;
        let mut notes = system::load_notes();
        if notes.is_empty() {
            notes.push(system::Note {
                id: system::new_note_id(),
                text: String::new(),
            });
        }
        // Restore the clipboard list. Timestamps are stored as unix seconds so
        // ages stay correct across restarts (an Instant cannot survive a boot).
        // Drop screenshots whose file was already cleaned from disk so the
        // history never shows blank rows after a restart.
        let clip_history: Vec<(String, SystemTime)> = system::load_clipboard_history()
            .into_iter()
            .filter(|(text, _)| match Self::clip_image_path(text) {
                Some(path) => std::path::Path::new(path).exists(),
                None => true,
            })
            .map(|(text, at)| (text, UNIX_EPOCH + Duration::from_secs(at)))
            .collect();
        // Restore the most recent conversation so the assistant keeps context
        // across restarts. New chats are created explicitly with the + button.
        let chats = system::load_chats();
        let (chat_id, chat_title, chat) = chats
            .first()
            .map(|c| (c.id, c.title.clone(), c.messages.clone()))
            .unwrap_or_else(|| (0, "Новый диалог".to_string(), Vec::new()));
        let keyboard_layout = system::keyboard_layout_code().unwrap_or_else(|| "EN".to_string());
        // Enumerating DDC/CI monitors costs a few milliseconds once; doing it at
        // startup keeps the metrics page instant when it opens.
        let monitors = system::brightness_monitors();
        let (avatar_tx, avatar_rx) = std::sync::mpsc::channel();
        Self {
            hwnd: windows::Win32::Foundation::HWND(std::ptr::null_mut()),
            t: 0.0,
            tv: 0.0,
            c: 0.0,
            cv: 0.0,
            toast_a: 0.0,
            toast_v: 0.0,
            expanded: false,
            mouse_in: false,
            leave_at: None,
            dialog_open: false,
            hover_since: None,
            tab: Tab::TABS
                .iter()
                .copied()
                .find(|t| !t.is_hidden(settings.hidden_tabs))
                .unwrap_or(Tab::Settings),
            hover: None,
            press: None,
            hits: Vec::new(),
            media,
            snap: Snapshot::default(),
            snap_version: 0,
            privacy: (false, false),
            next_privacy: now,
            mic_app: None,
            keyboard_layout,
            next_layout: now,
            vpn: system::VpnMonitor::new(),
            vpn_country: None,
            vpn_active: false,
            next_vpn: now,
            sampler: MetricsSampler::new(),
            next_metrics: now,
            monitors,
            brightness_sliders: Vec::new(),
            brightness_set_at: now,
            weather: None,
            weather_loading: false,
            weather_error: None,
            weather_rx: None,
            weather_next: now,
            weather_city_req: settings.weather_city.trim().to_string(),
            weather_focused: false,
            weather_edit: Sel::default(),
            weather_scroll_x: 0.0,
            weather_week: false,
            weather_redraw: now,
            discord: discord::Handle::new(
                discord_id,
                settings.discord_token.clone(),
                settings.discord_refresh.clone(),
                settings.discord_expires,
            ),
            discord_snap: discord::Snapshot::empty(discord::Mode::Setup, ""),
            discord_settings: false,
            next_discord: now,
            avatar_bytes: std::collections::HashMap::new(),
            avatar_pending: std::collections::HashSet::new(),
            avatar_rx,
            avatar_tx,
            clipboard_text: String::new(),
            clipboard_time: None,
            clip_history,
            clip_scroll: 0.0,
            clip_scroll_target: 0.0,
            clip_max_scroll: 0.0,
            clip_ignore_image: false,
            toast_until: None,
            toast_text: String::new(),
            toast_sub: String::new(),
            toast_kind: ToastKind::Timer,
            toast_w: TOAST_MIN_W,
            toast_path: None,
            download_watch: system::DownloadWatcher::new(),
            download_queue: std::collections::VecDeque::new(),
            update_state: update::State::Idle,
            update_rx: None,
            update_install_rx: None,
            next_update_check: now + Duration::from_secs(25),
            update_notified: None,
            suppress_expand_until: None,
            pending_notification: None,
            pending_open: None,
            pending_reveal: None,
            files: Vec::new(),
            file_drag: None,
            file_page: 0,
            last_file_click: None,
            notes,
            note_sel: 0,
            note_focused: false,
            note_scroll: 0.0,
            note_max_scroll: 0.0,
            note_follow: false,
            note_edit: Sel::default(),
            note_pills_offset: 0.0,
            note_pills_max: 0.0,
            note_pills_rect: Rect4::new(0.0, 0.0, 0.0, 0.0),
            timer_end: None,
            timer_total: 0.0,
            timer_task: None,
            timer_clock: None,
            timer_input: String::new(),
            timer_input_focused: false,
            timer_input_error: false,
            timer_edit: Sel::default(),
            timer_scroll_x: 0.0,
            text_drag: None,
            pending_caret: None,
            settings,
            settings_section: SettingsSection::General,
            settings_request: None,
            ai_focus: None,
            ai_edit: Sel::default(),
            ai_scroll_x: 0.0,
            ai_scroll_y: 0.0,
            ai_scroll_max: 0.0,
            chat: chat.clone(),
            chats,
            chat_id,
            chat_title,
            chat_input: String::new(),
            chat_focused: false,
            chat_scroll: 0.0,
            chat_scroll_target: 0.0,
            chat_max_scroll: 0.0,
            chat_follow: true,
            chat_edit: Sel::default(),
            chat_scroll_x: 0.0,
            chat_scroll_rect: Rect4::new(0.0, 0.0, 0.0, 0.0),
            chat_scroll_thumb: 0.0,
            chat_scroll_drag: false,
            chat_hist_rect: Rect4::new(0.0, 0.0, 0.0, 0.0),
            chat_hist_thumb: 0.0,
            chat_hist_drag: false,
            chat_copied: None,
        chat_sel: None,
        chat_sel_pending: None,
        chat_selecting: false,
            chat_panel_h,
            chat_resize_from: None,
            mixer_open: false,
            mixer_apps: Vec::new(),
            mixer_master: None,
            mixer_sliders: Vec::new(),
            mixer_refresh_at: Instant::now(),
            mixer_applied_at: Instant::now(),
            mixer_t: 0.0,
            mixer_glow: Vec::new(),
            welcome_active,
            welcome_t: 0.0,
            agent_rx: None,
            approvals_tx: None,
            agent_cancel: None,
            agent_chat_id: 0,
            pending_approval: None,
            chat_history_open: false,
            chat_hist_scroll: 0.0,
            chat_hist_scroll_target: 0.0,
            chat_hist_max_scroll: 0.0,
            chat_pending: false,
            chat_error: None,
            next_chat_anim: now,
            panel_h: PANEL_H,
            settings_scroll: 0.0,
            settings_scroll_target: 0.0,
            settings_max_scroll: 0.0,
            scroll_drag: None,
            scroll_geoms: [None; 6],
            discord_scroll: 0.0,
            discord_scroll_target: 0.0,
            discord_max_scroll: 0.0,
            discord_list_rect: Rect4::new(0.0, 0.0, 0.0, 0.0),
            picker: None,
            picker_scroll: 0.0,
            picker_max_scroll: 0.0,
            system_light: system::system_uses_light_theme(),
            clock_24: system::hour_is_24(),
            battery: system::battery_status(),
            next_battery: now,
            hide_for_app: false,
            next_hide_check: now,
            next_theme_check: now,
            scale,
            ui_scale_applied,
            hidden: false,
            hide_target: false,
            fade: 1.0,
            dirty: true,
            bars: 0.0,
            eq: EQ_IDLE,
            eq_h: 0.0,
            eq_s: 0.0,
            eq_v: 1.0,
            eq_target: (0.0, 0.0, 1.0),
            liquid: Liquid::default(),
            snow: {
                let mut seed = 0x5EED_1234u32;
                (0..SNOW_FLAKES)
                    .map(|_| Snowflake::spawn(&mut seed, false))
                    .collect()
            },
            snow_seed: 0x5EED_5678,
            next_snow: now,
            last_snow: now,
            shape_t: shape_now,
            skin_t: skin_now,
            pointer: None,
            next_liq: now,
            peak: 0.0,
            eq_ref: 0.0005,
            peak_meter: system::PeakMeter::new(),
            camera: system::CameraMonitor::new(),
            pill_w: PILL_W,
            next_audio: now,
            next_eq: now,
            next_progress: now,
            last: now,
            anim_dt: 0.0,
            toggle_anims: Vec::new(),
            quit: false,
            last_timer_sec: -1,
        }
    }

    pub fn mock(&mut self) {
        self.snap = Snapshot {
            has: true,
            title: "Neon Skyline".to_string(),
            artist: "Lumen".to_string(),
            playing: true,
            pos: 202.0,
            reported: 202.0,
            len: 261.0,
            thumb: None,
            thumb_key: "mock".to_string(),
            at: Some(Instant::now()),
            version: 1,
        };
        self.privacy = (true, true);
        self.sampler.current = crate::system::Metrics {
            cpu: 39.0,
            gpu: 46.0,
            ram: 64.0,
            down: 63.0 * 1024.0,
            up: 55.0 * 1024.0,
        };
        self.monitors = vec![
            crate::system::BrightnessMonitor::mock("S24R350", "\\\\.\\DISPLAY1", 0.72),
            crate::system::BrightnessMonitor::mock("Built-in Display", "\\\\.\\DISPLAY2", 0.45),
        ];
        self.settings.excluded_apps = vec!["firefox.exe".to_string(), "opencode.exe".to_string()];
        self.settings.hide_for_apps = true;
        self.set_shape_now(IslandShape::Capsule);
        self.settings.theme = IslandTheme::Dark;
        self.settings.island_color = None;
        self.settings.eq_gain = 100;
        self.system_light = false;
    }

    pub fn toast(&mut self, text: &str, secs: f32) {
        self.toast_kind = ToastKind::Timer;
        self.toast_text = text.to_string();
        self.toast_sub.clear();
        self.toast_until = Some(Instant::now() + Duration::from_secs_f32(secs));
        self.dirty = true;
    }

    pub fn toast_ok(&mut self, text: &str, secs: f32) {
        self.toast_kind = ToastKind::Check;
        self.toast_text = text.to_string();
        self.toast_sub.clear();
        self.toast_until = Some(Instant::now() + Duration::from_secs_f32(secs));
        self.dirty = true;
    }

    /// Two-line success notification: green check, bold title, dim subtitle.
    pub fn toast_ok2(&mut self, text: &str, sub: &str, secs: f32) {
        self.toast_kind = ToastKind::Check;
        self.toast_text = text.to_string();
        self.toast_sub = sub.to_string();
        self.toast_until = Some(Instant::now() + Duration::from_secs_f32(secs));
        self.dirty = true;
    }

    pub fn toast_keyboard(&mut self, code: &str, secs: f32) {
        self.toast_kind = ToastKind::Keyboard;
        self.toast_text = code.to_string();
        self.toast_sub.clear();
        self.toast_until = Some(Instant::now() + Duration::from_secs_f32(secs));
        self.dirty = true;
    }

    /// Two-line notification: bold title plus a dim subtitle.
    pub fn toast2(&mut self, text: &str, sub: &str, secs: f32) {
        self.toast_kind = ToastKind::Timer;
        self.toast_text = text.to_string();
        self.toast_sub = sub.to_string();
        self.toast_until = Some(Instant::now() + Duration::from_secs_f32(secs));
        self.dirty = true;
    }

    /// "Загружено" card shown when a file lands in Downloads.
    pub fn show_download(&mut self, file: system::DownloadedFile) {
        self.toast_kind = ToastKind::Download;
        self.toast_text = "Загружено".to_string();
        self.toast_sub = format!(
            "{} · {}",
            file.name,
            system::format_bytes(file.size)
        );
        self.toast_path = Some(file.path);
        self.toast_until = Some(Instant::now() + Duration::from_secs(7));
        self.dirty = true;
    }

    /// Queue a download if the island is already showing something else.
    pub fn queue_download(&mut self, file: system::DownloadedFile) {
        // Never interrupt a panel the user is working in or an alert that is
        // already on screen: the card appears as soon as the pill is free.
        if self.download_queue.len() >= 8 {
            self.download_queue.pop_front();
        }
        self.download_queue.push_back(file);
    }

    /// Folder button on the download card.
    fn download_card_active(&self) -> bool {
        self.toast_kind == ToastKind::Download && self.toast_until.is_some() && !self.expanded
    }

    /// The "update available" capsule stays collapsed while it is on screen,
    /// so a click cannot slip into the panel that starts expanding under the
    /// cursor. After the toast expires the island opens as usual.
    fn update_card_active(&self) -> bool {
        self.update_available()
            && self.toast_kind == ToastKind::Update
            && self
                .toast_until
                .map(|until| Instant::now() < until)
                .unwrap_or(false)
            && !self.expanded
    }

    pub fn open_download_folder(&mut self) {
        let Some(path) = self.toast_path.clone() else {
            return;
        };
        // Explorer must open the folder *and* select this file.
        self.pending_reveal = Some(path);
        self.dirty = true;
    }

    pub fn unfocus_timer_input(&mut self) {
        if self.timer_input_focused {
            self.timer_input_focused = false;
            self.timer_edit.anchor = self.timer_edit.caret;
            self.timer_input_error = false;
            if self.text_drag == Some(EditTarget::Timer) {
                self.text_drag = None;
            }
            if !self.mouse_in {
                self.leave_at = Some(
                    Instant::now() + Duration::from_millis(self.settings.close_delay_ms as u64),
                );
            }
            self.dirty = true;
        }
    }

    /// First non-empty line of the selected note, used for pills and reminders.
    pub fn current_note_title(&self) -> Option<String> {
        let note = self.notes.get(self.note_sel)?;
        let line = note.text.lines().find(|l| !l.trim().is_empty())?;
        let title = line.trim();
        let mut out: String = title.chars().take(80).collect();
        if title.chars().count() > 80 {
            out.push('…');
        }
        Some(out)
    }

    fn save_current_note(&self) {
        if let Some(note) = self.notes.get(self.note_sel) {
            system::save_note(note);
        }
    }

    fn note_changed(&mut self) {
        self.note_follow = true;
        self.dirty = true;
        self.save_current_note();
    }

    pub fn unfocus_note(&mut self) {
        if self.note_focused {
            self.note_focused = false;
            self.note_edit.anchor = self.note_edit.caret;
            if self.text_drag == Some(EditTarget::Note) {
                self.text_drag = None;
            }
            if !self.mouse_in {
                self.leave_at = Some(
                    Instant::now() + Duration::from_millis(self.settings.close_delay_ms as u64),
                );
            }
            self.dirty = true;
        }
    }

    /// Feed a WM_CHAR code point to the note editor. The caret is tracked in
    /// `note_edit`, so insertions, selections and deletion all work like a
    /// normal text field.
    pub fn on_note_char(&mut self, ch: u32) -> bool {
        if !self.note_focused {
            return false;
        }
        let len = self
            .notes
            .get(self.note_sel)
            .map(|n| char_len(&n.text))
            .unwrap_or(0);
        let mut sel = self.note_edit;
        sel.caret = sel.caret.min(len);
        sel.anchor = sel.anchor.min(len);
        match ch {
            13 => {
                if let Some(note) = self.notes.get_mut(self.note_sel) {
                    let caret = replace_range(&mut note.text, sel, "\n");
                    sel = Sel::at(caret);
                }
                self.note_edit = sel;
                self.note_changed();
            }
            27 => self.unfocus_note(),
            8 => {
                if let Some(note) = self.notes.get_mut(self.note_sel) {
                    sel = backspace_sel(&mut note.text, sel);
                }
                self.note_edit = sel;
                self.note_changed();
            }
            0..=31 => {}
            _ => {
                if let Some(c) = char::from_u32(ch) {
                    if !c.is_control() {
                        let mut one = [0u8; 4];
                        let piece = c.encode_utf8(&mut one);
                        let mut changed = false;
                        if let Some(note) = self.notes.get_mut(self.note_sel) {
                            // Selection removal can shrink the text enough that
                            // the limit is not hit even for long notes.
                            if note.text.chars().count() < 20_000 {
                                let caret = replace_range(&mut note.text, sel, piece);
                                sel = Sel::at(caret);
                                changed = true;
                            }
                        }
                        if changed {
                            self.note_edit = sel;
                            self.note_changed();
                        }
                    }
                }
            }
        }
        true
    }

    pub fn paste_note_text(&mut self, text: &str) {
        if !self.note_focused {
            return;
        }
        let clean = text.replace("\r\n", "\n").replace('\r', "\n");
        let len = self
            .notes
            .get(self.note_sel)
            .map(|n| char_len(&n.text))
            .unwrap_or(0);
        let mut sel = self.note_edit;
        sel.caret = sel.caret.min(len);
        sel.anchor = sel.anchor.min(len);
        let room = 20_000usize.saturating_sub(len - (sel.range().1 - sel.range().0));
        let addition: String = clean
            .chars()
            .filter(|c| *c == '\n' || *c == '\t' || !c.is_control())
            .take(room)
            .collect();
        if addition.is_empty() {
            return;
        }
        if let Some(note) = self.notes.get_mut(self.note_sel) {
            let caret = replace_range(&mut note.text, sel, &addition);
            sel = Sel::at(caret);
        }
        self.note_edit = sel;
        self.note_changed();
    }

    pub fn unfocus_chat(&mut self) {
        if self.chat_focused {
            self.chat_focused = false;
            self.chat_edit.anchor = self.chat_edit.caret;
            if self.text_drag == Some(EditTarget::Chat) {
                self.text_drag = None;
            }
            if !self.mouse_in {
                self.leave_at = Some(
                    Instant::now() + Duration::from_millis(self.settings.close_delay_ms as u64),
                );
            }
            self.dirty = true;
        }
    }

    /// WM_CHAR input for the assistant prompt (single-line, Enter sends).
    pub fn on_chat_char(&mut self, ch: u32) -> bool {
        if !self.chat_focused {
            return false;
        }
        let len = char_len(&self.chat_input);
        let mut sel = self.chat_edit;
        sel.caret = sel.caret.min(len);
        sel.anchor = sel.anchor.min(len);
        match ch {
            8 => {
                sel = backspace_sel(&mut self.chat_input, sel);
                self.chat_edit = sel;
                self.dirty = true;
            }
            13 => {
                self.chat_edit = Sel::default();
                self.chat_send();
            }
            27 => self.unfocus_chat(),
            0..=31 => {}
            _ => {
                if let Some(c) = char::from_u32(ch) {
                    if !c.is_control() && self.chat_input.chars().count() < 4000 {
                        let mut one = [0u8; 4];
                        let piece = c.encode_utf8(&mut one);
                        let caret = replace_range(&mut self.chat_input, sel, piece);
                        self.chat_edit = Sel::at(caret);
                        self.dirty = true;
                    }
                }
            }
        }
        true
    }

    pub fn paste_chat(&mut self, text: &str) {
        if !self.chat_focused {
            return;
        }
        let len = char_len(&self.chat_input);
        let mut sel = self.chat_edit;
        sel.caret = sel.caret.min(len);
        sel.anchor = sel.anchor.min(len);
        let room = 4000usize.saturating_sub(len - (sel.range().1 - sel.range().0));
        let addition: String = text
            .chars()
            .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
            .filter(|c| !c.is_control())
            .take(room)
            .collect();
        if !addition.is_empty() {
            let caret = replace_range(&mut self.chat_input, sel, &addition);
            self.chat_edit = Sel::at(caret);
            self.dirty = true;
        }
    }

    /// Folder the agent is allowed to touch. An empty setting means the
    /// process working directory (usually the folder the island was started
    /// from, e.g. the project root).
    pub fn agent_workspace(&self) -> std::path::PathBuf {
        let raw = self.settings.ai_workspace.trim();
        if raw.is_empty() {
            std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
        } else {
            std::path::PathBuf::from(raw)
        }
    }

    /// Stop any running agent and forget its channel. Used when the user
    /// starts or opens another conversation.
    fn cancel_agent(&mut self) {
        if let Some(c) = self.agent_cancel.take() {
            c.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(tx) = self.approvals_tx.take() {
            let _ = tx.send(false);
        }
        self.agent_rx = None;
        self.pending_approval = None;
        self.chat_pending = false;
        self.agent_chat_id = 0;
    }

    /// Write the current conversation to `%APPDATA%\MellowBar\chats`.
    pub fn persist_chat(&mut self) {
        if self.chat.is_empty() {
            return;
        }
        if self.chat_id == 0 {
            let mut id = system::new_note_id();
            while self.chats.iter().any(|c| c.id == id) {
                id += 1;
            }
            self.chat_id = id;
        }
        let chat = system::Chat {
            id: self.chat_id,
            title: self.chat_title.clone(),
            updated: unix_now(),
            messages: self.chat.clone(),
        };
        system::save_chat(&chat);
        self.chats.retain(|c| c.id != chat.id);
        self.chats.push(chat);
        self.chats.sort_by(|a, b| b.updated.cmp(&a.updated));
        self.chats.truncate(300);
    }

    /// Start a blank conversation. The current one stays in the history list.
    pub fn new_chat(&mut self) {
        self.persist_chat();
        self.cancel_agent();
        self.chat.clear();
        self.chat_id = 0;
        self.chat_title = "Новый диалог".to_string();
        self.chat_input.clear();
        self.chat_edit = Sel::default();
        self.chat_scroll = 0.0;
        self.chat_scroll_target = 0.0;
        self.chat_max_scroll = 0.0;
        self.chat_follow = true;
        self.chat_scroll_x = 0.0;
        self.chat_error = None;
        self.chat_history_open = false;
        self.chat_focused = false;
        self.chat_copied = None;
        self.chat_sel = None;
        self.chat_sel_pending = None;
        self.chat_selecting = false;
        self.dirty = true;
    }

    pub fn open_chat(&mut self, index: usize) {
        let Some(saved) = self.chats.get(index).cloned() else {
            return;
        };
        if saved.id == self.chat_id && !self.chat.is_empty() {
            self.chat_history_open = false;
            self.dirty = true;
            return;
        }
        self.persist_chat();
        self.cancel_agent();
        self.chat = saved.messages;
        self.chat_id = saved.id;
        self.chat_title = saved.title;
        self.chat_input.clear();
        self.chat_edit = Sel::default();
        self.chat_scroll = f32::MAX;
        self.chat_scroll_target = f32::MAX;
        self.chat_follow = true;
        self.chat_scroll_x = 0.0;
        self.chat_error = None;
        self.chat_history_open = false;
        self.chat_focused = false;
        self.chat_copied = None;
        self.chat_sel = None;
        self.chat_sel_pending = None;
        self.chat_selecting = false;
        self.dirty = true;
    }

    pub fn delete_chat(&mut self, index: usize) {
        let Some(saved) = self.chats.get(index).cloned() else {
            return;
        };
        self.cancel_agent();
        system::delete_chat(saved.id);
        self.chats.remove(index);
        if saved.id == self.chat_id {
            self.chat.clear();
            self.chat_id = 0;
            self.chat_title = "Новый диалог".to_string();
            self.chat_scroll = 0.0;
            self.chat_scroll_target = 0.0;
            self.chat_follow = true;
        }
        self.chat_history_open = !self.chats.is_empty();
        self.dirty = true;
    }

    /// Start a request on a worker thread. Progress arrives as `agent::Event`s
    /// and is appended by `tick`.
    pub fn chat_send(&mut self) {
        if self.chat_pending {
            return;
        }
        let text = self.chat_input.trim().to_string();
        if text.is_empty() {
            return;
        }
        if self.chat_id == 0 {
            let mut id = system::new_note_id();
            while self.chats.iter().any(|c| c.id == id) {
                id += 1;
            }
            self.chat_id = id;
        }
        if self.chat_title.trim().is_empty() || self.chat_title == "Новый диалог" {
            self.chat_title = title_from_text(&text);
        }
        self.chat.push(ChatMsg::user(text));
        self.chat_input.clear();
        self.chat_edit = Sel::default();
        self.chat_sel = None;
        self.chat_sel_pending = None;
        self.chat_selecting = false;
        self.chat_scroll_x = 0.0;
        self.chat_error = None;
        self.chat_pending = true;
        self.chat_follow = true;
        self.chat_scroll = f32::MAX; // clamped to the bottom when drawn
        self.chat_scroll_target = f32::MAX;
        self.chat_history_open = false;
        self.persist_chat();

        let history = history_window(&self.chat);
        let workspace = self.agent_workspace();
        let system = if self.settings.ai_agent {
            agent::agent_system_prompt(&self.settings.ai_system, &workspace)
        } else {
            self.settings.ai_system.clone()
        };
        let cfg = ai::Config {
            base: self.settings.ai_base.clone(),
            key: self.settings.ai_key.clone(),
            model: self.settings.ai_model.clone(),
            mode: self.settings.ai_mode,
            system,
            agent: self.settings.ai_agent,
        };
        let (etx, erx) = std::sync::mpsc::channel();
        let (atx, arx) = std::sync::mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.agent_rx = Some(erx);
        self.approvals_tx = Some(atx);
        self.agent_cancel = Some(cancel.clone());
        self.agent_chat_id = self.chat_id;
        let ask = self.settings.ai_confirm;
        std::thread::spawn(move || {
            agent::run(cfg, workspace, history, etx, arx, ask, cancel);
        });
        self.dirty = true;
    }

    fn ai_value_mut(&mut self, field: AiField) -> &mut String {
        match field {
            AiField::Base => &mut self.settings.ai_base,
            AiField::Key => &mut self.settings.ai_key,
            AiField::Model => &mut self.settings.ai_model,
            AiField::Workspace => &mut self.settings.ai_workspace,
            AiField::System => &mut self.settings.ai_system,
            AiField::Nickname => &mut self.settings.nickname,
            AiField::DiscordId => &mut self.settings.discord_client_id,
        }
    }

    pub fn on_ai_char(&mut self, ch: u32) -> bool {
        let Some(field) = self.ai_focus else {
            return false;
        };
        let len = char_len(self.ai_value_mut(field));
        let mut sel = self.ai_edit;
        sel.caret = sel.caret.min(len);
        sel.anchor = sel.anchor.min(len);
        match ch {
            8 => {
                let value = self.ai_value_mut(field);
                sel = backspace_sel(value, sel);
                self.ai_edit = sel;
                self.dirty = true;
            }
            // The system prompt is a wrapped block, so Enter starts a new
            // paragraph there. Paths and single-line fields commit instead.
            13 if field == AiField::System => {
                let value = self.ai_value_mut(field);
                let caret = replace_range(value, sel, "\n");
                self.ai_edit = Sel::at(caret);
                self.dirty = true;
            }
            13 | 27 => self.unfocus_ai(),
            0..=31 => {}
            _ => {
                if let Some(c) = char::from_u32(ch) {
                    if !c.is_control() {
                        let mut one = [0u8; 4];
                        let piece = c.encode_utf8(&mut one);
                        let value = self.ai_value_mut(field);
                        let caret = replace_range(value, sel, piece);
                        self.ai_edit = Sel::at(caret);
                        self.dirty = true;
                    }
                }
            }
        }
        true
    }

    pub fn paste_ai(&mut self, text: &str) {
        let Some(field) = self.ai_focus else {
            return;
        };
        let len = char_len(self.ai_value_mut(field));
        let mut sel = self.ai_edit;
        sel.caret = sel.caret.min(len);
        sel.anchor = sel.anchor.min(len);
        // The prompt editor is multiline; keep its paragraphs. The remaining
        // fields are single-line, so newlines become spaces there.
        let keep_lines = field == AiField::System;
        let addition: String = text
            .chars()
            .map(|c| {
                if !keep_lines && (c == '\r' || c == '\n') {
                    ' '
                } else if c == '\r' {
                    '\n'
                } else {
                    c
                }
            })
            .filter(|c| !c.is_control() || (keep_lines && *c == '\n'))
            .collect();
        if !addition.is_empty() {
            let value = self.ai_value_mut(field);
            let caret = replace_range(value, sel, &addition);
            self.ai_edit = Sel::at(caret);
            self.dirty = true;
        }
    }

    pub fn unfocus_ai(&mut self) {
        if let Some(field) = self.ai_focus.take() {
            self.ai_edit.anchor = self.ai_edit.caret;
            if self.text_drag == Some(EditTarget::Ai) {
                self.text_drag = None;
            }
            if field == AiField::DiscordId {
                // Keep the text; the "Подключить" button starts the sign-in so
                // typing an id does not pop a consent dialog on every blur.
            }
            self.save();
            self.dirty = true;
        }
    }

    /// Leave the city field, saving it. The next tick notices the changed city
    /// and starts a fresh forecast.
    pub fn unfocus_weather(&mut self) {
        if self.weather_focused {
            self.weather_focused = false;
            self.weather_edit.anchor = self.weather_edit.caret;
            if self.text_drag == Some(EditTarget::Weather) {
                self.text_drag = None;
            }
            // Keep the field and the persisted file in sync: spaces are
            // trimmed and an empty city falls back to the default.
            let trimmed = self.settings.weather_city.trim().to_string();
            self.settings.weather_city = if trimmed.is_empty() {
                "Москва".to_string()
            } else {
                trimmed
            };
            let len = self.settings.weather_city.chars().count();
            self.weather_edit.caret = self.weather_edit.caret.min(len);
            self.weather_edit.anchor = self.weather_edit.anchor.min(len);
            if !self.mouse_in {
                self.leave_at = Some(
                    Instant::now() + Duration::from_millis(self.settings.close_delay_ms as u64),
                );
            }
            self.save();
            self.dirty = true;
        }
    }

    /// WM_CHAR input for the city field (single line, Enter reloads).
    pub fn on_weather_char(&mut self, ch: u32) -> bool {
        if !self.weather_focused {
            return false;
        }
        let len = char_len(&self.settings.weather_city);
        let mut sel = self.weather_edit;
        sel.caret = sel.caret.min(len);
        sel.anchor = sel.anchor.min(len);
        match ch {
            13 => {
                self.unfocus_weather();
                self.weather_next = Instant::now();
            }
            27 => self.unfocus_weather(),
            8 => {
                let value = &mut self.settings.weather_city;
                sel = backspace_sel(value, sel);
                self.weather_edit = sel;
                self.dirty = true;
            }
            0..=31 => {}
            _ => {
                if let Some(c) = char::from_u32(ch) {
                    if !c.is_control() && len < 48 {
                        let mut one = [0u8; 4];
                        let piece = c.encode_utf8(&mut one);
                        let value = &mut self.settings.weather_city;
                        let caret = replace_range(value, sel, piece);
                        self.weather_edit = Sel::at(caret);
                        self.dirty = true;
                    }
                }
            }
        }
        true
    }

    pub fn paste_weather(&mut self, text: &str) {
        if !self.weather_focused {
            return;
        }
        let len = char_len(&self.settings.weather_city);
        let mut sel = self.weather_edit;
        sel.caret = sel.caret.min(len);
        sel.anchor = sel.anchor.min(len);
        let addition: String = text
            .chars()
            .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
            .filter(|c| !c.is_control())
            .take(48usize.saturating_sub(len))
            .collect();
        if !addition.is_empty() {
            let value = &mut self.settings.weather_city;
            let caret = replace_range(value, sel, &addition);
            self.weather_edit = Sel::at(caret);
            self.dirty = true;
        }
    }

    /// Parse "23:00 Постирать вещи" and start the countdown for that clock
    /// time (today, or tomorrow if it already passed). Invalid input keeps the
    /// field focused and shows the hint in orange.
    pub fn submit_timer_input(&mut self) {
        let text = self.timer_input.trim().to_string();
        if text.is_empty() {
            // An empty "Старт" just puts the caret back in the field.
            self.timer_input_focused = true;
            self.timer_input_error = false;
            self.dirty = true;
            return;
        }
        match parse_clock_task(&text) {
            Some((h, m, task)) => {
                let secs = system::seconds_until_local(h, m);
                self.timer_end = Some(Instant::now() + Duration::from_secs_f64(secs));
                self.timer_total = secs;
                self.timer_task = if task.is_empty() { None } else { Some(task) };
                self.timer_clock = Some((h, m));
                self.last_timer_sec = -1;
                self.timer_input.clear();
                self.timer_input_error = false;
                self.unfocus_timer_input();
                self.dirty = true;
            }
            None => {
                self.timer_input_focused = true;
                self.timer_input_error = true;
                self.dirty = true;
            }
        }
    }

    /// Which text field currently owns the keyboard.
    pub fn active_edit(&self) -> Option<EditTarget> {
        if self.weather_focused {
            Some(EditTarget::Weather)
        } else if self.note_focused {
            Some(EditTarget::Note)
        } else if self.timer_input_focused {
            Some(EditTarget::Timer)
        } else if self.chat_focused {
            Some(EditTarget::Chat)
        } else if self.ai_focus.is_some() {
            Some(EditTarget::Ai)
        } else {
            None
        }
    }

    fn target_text(&self, target: EditTarget) -> String {
        match target {
            EditTarget::Note => self
                .notes
                .get(self.note_sel)
                .map(|n| n.text.clone())
                .unwrap_or_default(),
            EditTarget::Timer => self.timer_input.clone(),
            EditTarget::Chat => self.chat_input.clone(),
            EditTarget::Ai => self
                .ai_focus
                .map(|f| self.ai_value(f).to_string())
                .unwrap_or_default(),
            EditTarget::Weather => self.settings.weather_city.clone(),
        }
    }

    fn target_sel(&self, target: EditTarget) -> Sel {
        match target {
            EditTarget::Note => self.note_edit,
            EditTarget::Timer => self.timer_edit,
            EditTarget::Chat => self.chat_edit,
            EditTarget::Ai => self.ai_edit,
            EditTarget::Weather => self.weather_edit,
        }
    }

    fn set_target_sel(&mut self, target: EditTarget, sel: Sel) {
        match target {
            EditTarget::Note => {
                self.note_edit = sel;
                self.note_follow = true;
                self.dirty = true;
            }
            EditTarget::Timer => {
                self.timer_edit = sel;
                self.dirty = true;
            }
            EditTarget::Chat => {
                self.chat_edit = sel;
                self.dirty = true;
            }
            EditTarget::Ai => {
                self.ai_edit = sel;
                self.dirty = true;
            }
            EditTarget::Weather => {
                self.weather_edit = sel;
                self.dirty = true;
            }
        }
    }

    fn ai_value(&self, field: AiField) -> &str {
        match field {
            AiField::Base => &self.settings.ai_base,
            AiField::Key => &self.settings.ai_key,
            AiField::Model => &self.settings.ai_model,
            AiField::Workspace => &self.settings.ai_workspace,
            AiField::System => &self.settings.ai_system,
            AiField::Nickname => &self.settings.nickname,
            AiField::DiscordId => &self.settings.discord_client_id,
        }
    }

    fn delete_forward(&mut self, target: EditTarget) {
        let text = self.target_text(target);
        let len = char_len(&text);
        let mut sel = self.target_sel(target);
        sel.caret = sel.caret.min(len);
        sel.anchor = sel.anchor.min(len);
        if !sel.is_empty() {
            let (a, b) = sel.range();
            self.delete_target_range(target, a, b);
        } else if sel.caret < len {
            self.delete_target_range(target, sel.caret, sel.caret + 1);
        }
    }

    fn delete_target_range(&mut self, target: EditTarget, a: usize, b: usize) {
        let removed = Sel {
            caret: a,
            anchor: b,
        };
        let at = match target {
            EditTarget::Note => {
                if let Some(note) = self.notes.get_mut(self.note_sel) {
                    let (at, _) = delete_range(&mut note.text, removed);
                    self.save_current_note();
                    at
                } else {
                    a
                }
            }
            EditTarget::Timer => {
                let (at, _) = delete_range(&mut self.timer_input, removed);
                at
            }
            EditTarget::Chat => {
                let (at, _) = delete_range(&mut self.chat_input, removed);
                at
            }
            EditTarget::Ai => {
                if let Some(field) = self.ai_focus {
                    let (at, _) = delete_range(self.ai_value_mut(field), removed);
                    at
                } else {
                    a
                }
            }
            EditTarget::Weather => {
                let (at, _) = delete_range(&mut self.settings.weather_city, removed);
                at
            }
        };
        self.set_target_sel(target, Sel::at(at));
        self.dirty = true;
    }

    fn selected_text(&self, target: EditTarget) -> Option<String> {
        let text = self.target_text(target);
        let sel = self.target_sel(target);
        let (a, b) = sel.range();
        if a >= b {
            return None;
        }
        let out: String = text.chars().skip(a).take(b - a).collect();
        if out.is_empty() {
            None
        } else {
            Some(out)
        }
    }

    /// Shared caret/selection keys. Returns true when the key was consumed.
    /// Backspace and Enter arrive as WM_CHAR, so they are handled by the
    /// per-field char functions instead.
    pub fn on_edit_key(&mut self, key: u16, ctrl: bool, shift: bool) -> bool {
        let Some(target) = self.active_edit() else {
            return false;
        };
        const VK_LEFT: u16 = 0x25;
        const VK_RIGHT: u16 = 0x27;
        const VK_HOME: u16 = 0x24;
        const VK_END: u16 = 0x23;
        const VK_DELETE: u16 = 0x2E;
        let text = self.target_text(target);
        let len = char_len(&text);
        let mut sel = self.target_sel(target);
        sel.caret = sel.caret.min(len);
        sel.anchor = sel.anchor.min(len);
        let handled = match key {
            VK_LEFT => {
                let p = if !shift && !sel.is_empty() {
                    sel.range().0
                } else if sel.caret > 0 {
                    sel.caret - 1
                } else {
                    0
                };
                sel.place(p, shift);
                self.set_target_sel(target, sel);
                true
            }
            VK_RIGHT => {
                let p = if !shift && !sel.is_empty() {
                    sel.range().1
                } else if sel.caret < len {
                    sel.caret + 1
                } else {
                    len
                };
                sel.place(p, shift);
                self.set_target_sel(target, sel);
                true
            }
            VK_HOME => {
                sel.place(0, shift);
                self.set_target_sel(target, sel);
                true
            }
            VK_END => {
                sel.place(len, shift);
                self.set_target_sel(target, sel);
                true
            }
            VK_DELETE => {
                self.delete_forward(target);
                true
            }
            0x41 if ctrl => {
                sel.select_all(len);
                self.set_target_sel(target, sel);
                true
            }
            0x43 if ctrl => {
                if let Some(text) = self.selected_text(target) {
                    system::write_clipboard_text(self.hwnd, &text);
                }
                true
            }
            0x58 if ctrl => {
                if let Some(text) = self.selected_text(target) {
                    system::write_clipboard_text(self.hwnd, &text);
                    let (a, b) = self.target_sel(target).range();
                    if a < b {
                        self.delete_target_range(target, a, b);
                    }
                }
                true
            }
            _ => false,
        };
        if handled {
            self.dirty = true;
        }
        handled
    }

    /// Called on a mouse press inside a writable field: changes focus exactly
    /// like a click, but leaves caret placement to the next draw where the text
    /// layout is available.
    pub fn begin_text_press(&mut self, hit: Hit, x: f32, y: f32) -> bool {
        let target = match hit {
            Hit::NoteEditor => {
                self.timer_input_focused = false;
                self.chat_focused = false;
                self.unfocus_ai();
                self.note_focused = true;
                EditTarget::Note
            }
            Hit::TimerInput => {
                self.note_focused = false;
                self.chat_focused = false;
                self.unfocus_ai();
                self.timer_input_focused = true;
                EditTarget::Timer
            }
            Hit::ChatInput => {
                self.note_focused = false;
                self.timer_input_focused = false;
                self.unfocus_ai();
                self.chat_focused = true;
                EditTarget::Chat
            }
            Hit::AiField(field) => {
                self.note_focused = false;
                self.timer_input_focused = false;
                self.chat_focused = false;
                if self.ai_focus != Some(field) {
                    self.ai_scroll_y = 0.0;
                }
                self.ai_focus = Some(field);
                EditTarget::Ai
            }
            Hit::WeatherInput => {
                self.note_focused = false;
                self.timer_input_focused = false;
                self.chat_focused = false;
                self.unfocus_ai();
                self.weather_focused = true;
                EditTarget::Weather
            }
            _ => return false,
        };
        self.text_drag = Some(target);
        self.pending_caret = Some((target, x, y, false));
        self.leave_at = None;
        self.hover = Some(hit);
        self.dirty = true;
        true
    }

    /// Mouse drag inside a text field extends the selection. The very first
    /// press is resolved by the next draw so the anchor is the click point; a
    /// drag arriving before that frame must not replace it.
    pub fn drag_text(&mut self, x: f32, y: f32) {
        if let Some(target) = self.text_drag {
            if matches!(self.pending_caret, Some((t, _, _, false)) if t == target) {
                return;
            }
            self.pending_caret = Some((target, x, y, true));
            self.dirty = true;
        }
    }

    /// Feed a WM_CHAR code point to the timer field. Returns true when the key
    /// belonged to the field (so the caller can swallow the message).
    pub fn on_timer_char(&mut self, ch: u32) -> bool {
        if !self.timer_input_focused {
            return false;
        }
        let len = char_len(&self.timer_input);
        let mut sel = self.timer_edit;
        sel.caret = sel.caret.min(len);
        sel.anchor = sel.anchor.min(len);
        match ch {
            13 => self.submit_timer_input(),
            27 => self.unfocus_timer_input(),
            8 => {
                sel = backspace_sel(&mut self.timer_input, sel);
                self.timer_edit = sel;
                self.timer_input_error = false;
                self.dirty = true;
            }
            0..=31 => {}
            _ => {
                if let Some(c) = char::from_u32(ch) {
                    if !c.is_control() && self.timer_input.chars().count() < 72 {
                        let mut one = [0u8; 4];
                        let piece = c.encode_utf8(&mut one);
                        let caret = replace_range(&mut self.timer_input, sel, piece);
                        self.timer_edit = Sel::at(caret);
                        self.timer_input_error = false;
                        self.dirty = true;
                    }
                }
            }
        }
        true
    }

    pub fn paste_timer_input(&mut self, text: &str) {
        if !self.timer_input_focused {
            return;
        }
        let len = char_len(&self.timer_input);
        let mut sel = self.timer_edit;
        sel.caret = sel.caret.min(len);
        sel.anchor = sel.anchor.min(len);
        let line = text.lines().next().unwrap_or("");
        let room = 72usize.saturating_sub(len - (sel.range().1 - sel.range().0));
        let addition: String = line
            .chars()
            .filter(|c| !c.is_control())
            .take(room)
            .collect();
        if !addition.is_empty() {
            let caret = replace_range(&mut self.timer_input, sel, &addition);
            self.timer_edit = Sel::at(caret);
        }
        self.timer_input_error = false;
        self.dirty = true;
    }

    pub fn set_expanded(&mut self, v: bool) {
        if !v {
            self.timer_input_focused = false;
            self.note_focused = false;
            self.chat_focused = false;
            // The mixer lives beside the island, so it cannot stay open once
            // the island itself collapses.
            self.mixer_open = false;
            self.note_edit.anchor = self.note_edit.caret;
            self.timer_edit.anchor = self.timer_edit.caret;
            self.chat_edit.anchor = self.chat_edit.caret;
            self.ai_edit.anchor = self.ai_edit.caret;
            self.text_drag = None;
            self.pending_caret = None;
        }
        if v {
            self.hover_since = None;
        } else {
            self.chat_focused = false;
            self.unfocus_ai();
        }
        if self.expanded != v {
            self.expanded = v;
            self.dirty = true;
            if self.settings.skin == IslandSkin::Liquid {
                // A velocity kick makes the blob start moving on the same frame
                // as the input; the stretch spring in `liquid_tick` turns that
                // velocity into a tall/thin pull instead of a plain resize.
                if v {
                    self.tv += 6.5;
                    self.liquid.energy = 1.0;
                    self.liquid.phase += 0.25;
                } else {
                    self.tv -= 4.5;
                    self.liquid.energy = 0.9;
                    self.liquid.phase += 0.2;
                }
            }
        }
    }

    /// Play the welcome card again (first run or the Appearance preview).
    pub fn start_welcome(&mut self) {
        self.welcome_active = true;
        self.welcome_t = 0.0;
        self.set_expanded(false);
        self.dirty = true;
    }

    pub fn finish_welcome(&mut self) {
        if !self.welcome_active {
            return;
        }
        self.welcome_active = false;
        self.welcome_t = 0.0;
        self.settings.welcome_seen = true;
        self.save();
        self.dirty = true;
    }

    /// The cursor is over the card: dismiss it early and reveal the island.
    pub fn dismiss_welcome(&mut self) {
        if self.welcome_active {
            self.finish_welcome();
        }
    }

    /// Start a chat-panel resize or scrollbar drag from a press. Returns true
    /// when the press belongs to one of those drag controls.
    pub fn begin_chat_drag(&mut self, h: Hit, y: f32) -> bool {
        match h {
            Hit::ChatResize => {
                self.chat_resize_from = Some((self.panel_h, y));
                self.chat_scroll_drag = false;
                self.chat_hist_drag = false;
                true
            }
            Hit::ChatScroll => {
                self.chat_scroll_drag = true;
                self.chat_hist_drag = false;
                self.drag_chat_scroll(y);
                true
            }
            Hit::ChatHistoryScroll => {
                self.chat_hist_drag = true;
                self.chat_scroll_drag = false;
                self.drag_chat_hist_scroll(y);
                true
            }
            Hit::Scrollbar(area) => {
                self.scroll_drag = Some(area);
                self.drag_scroll(y);
                true
            }
            _ => false,
        }
    }

    /// Press inside a conversation bubble: remember the anchor and let the next
    /// draw turn the click point into a character index. Returns true when the
    /// press should capture the mouse for a drag selection.
    pub fn begin_chat_select(&mut self, h: Hit, x: f32, y: f32) -> bool {
        let Hit::ChatText(i) = h else {
            return false;
        };
        self.unfocus_timer_input();
        self.unfocus_note();
        self.unfocus_chat();
        self.unfocus_ai();
        self.unfocus_weather();
        self.chat_sel_pending = Some((i, x, y, false));
        self.chat_selecting = true;
        self.press = Some(h);
        true
    }

    /// Extend the conversation selection while the mouse is held.
    pub fn drag_chat_select(&mut self, x: f32, y: f32) {
        if !self.chat_selecting {
            return;
        }
        let msg = match self.chat_sel_pending {
            Some((i, _, _, _)) => Some(i),
            None => self.chat_sel.map(|s| s.msg),
        };
        if let Some(i) = msg {
            self.chat_sel_pending = Some((i, x, y, true));
            self.dirty = true;
        }
    }

    /// Copy the selected part of a chat message. Returns true when something
    /// was actually copied.
    pub fn copy_chat_selection(&mut self) -> bool {
        let Some(sel) = self.chat_sel else {
            return false;
        };
        let Some(msg) = self.chat.get(sel.msg) else {
            return false;
        };
        let (a, b) = sel.range();
        let len = msg.text.chars().count();
        let a = a.min(len);
        let b = b.min(len);
        if a >= b {
            return false;
        }
        let text: String = msg.text.chars().skip(a).take(b - a).collect();
        let hwnd = self.hwnd;
        system::write_clipboard_text(hwnd, &text);
        self.clipboard_text = text;
        self.clipboard_time = Some(Instant::now());
        self.chat_copied = Some((sel.msg, Instant::now()));
        self.dirty = true;
        true
    }

    /// Shows/hides the volume mixer on the music page.
    pub fn toggle_mixer(&mut self) {
        self.mixer_open = !self.mixer_open;
        if self.mixer_open {
            self.refresh_mixer();
        }
        self.dirty = true;
    }

    /// Re-reads the master volume and the list of apps with audio sessions.
    pub fn refresh_mixer(&mut self) {
        self.mixer_master = system::master_volume();
        self.mixer_apps = system::audio_sessions();
        self.mixer_refresh_at = Instant::now() + Duration::from_millis(1400);
        self.dirty = true;
    }

    /// Starts dragging a mixer slider. Returns true when the press belongs to
    /// one of the sliders so the window can capture the mouse.
    pub fn begin_mixer_drag(&mut self, h: Hit, y: f32) -> bool {
        if let Hit::MixerSlider(target) = h {
            self.press = Some(h);
            self.set_mixer_volume(target, y, true);
            true
        } else {
            false
        }
    }

    pub fn drag_mixer(&mut self, y: f32) {
        if let Some(Hit::MixerSlider(target)) = self.press {
            self.set_mixer_volume(target, y, false);
        }
    }

    pub fn file_page_count(&self) -> usize {
        (self.files.len().saturating_add(FILES_PER_PAGE - 1)) / FILES_PER_PAGE
    }

    /// Starts dragging a monitor brightness slider.
    pub fn begin_brightness_drag(&mut self, h: Hit, x: f32) -> bool {
        if let Hit::Brightness(i) = h {
            self.press = Some(h);
            self.set_brightness(i, x, true);
            true
        } else {
            false
        }
    }

    pub fn drag_brightness(&mut self, x: f32) {
        if let Some(Hit::Brightness(i)) = self.press {
            self.set_brightness(i, x, false);
        }
    }

    /// Push the final value on release even if the last move was throttled.
    pub fn finish_brightness_drag(&mut self) {
        if let Some(Hit::Brightness(i)) = self.press {
            if let Some(mon) = self.monitors.get_mut(i) {
                mon.apply();
            }
        }
    }

    fn set_brightness(&mut self, i: usize, x: f32, force: bool) {
        let Some(rect) = self
            .brightness_sliders
            .iter()
            .find(|(j, _)| *j == i)
            .map(|(_, r)| *r)
        else {
            return;
        };
        let level = ((x - rect.x) / rect.w.max(1.0)).clamp(0.0, 1.0);
        let now = Instant::now();
        let Some(mon) = self.monitors.get_mut(i) else {
            return;
        };
        if (mon.level - level).abs() < 0.001 && !force {
            return;
        }
        mon.level = level;
        // DDC/CI writes to an external monitor can take tens of milliseconds.
        if force || now.duration_since(self.brightness_set_at) >= Duration::from_millis(90) {
            mon.apply();
            self.brightness_set_at = now;
        }
        self.dirty = true;
    }

    fn set_mixer_volume(&mut self, target: MixerTarget, y: f32, force: bool) {
        let Some(rect) = self
            .mixer_sliders
            .iter()
            .find(|(t, _)| *t == target)
            .map(|(_, r)| *r)
        else {
            return;
        };
        let value = fader_value(rect.y, rect.h, y);
        match target {
            MixerTarget::Master => self.mixer_master = Some(value),
            MixerTarget::App(pid) => {
                if let Some(app) = self.mixer_apps.iter_mut().find(|a| a.pid == pid) {
                    app.volume = value;
                }
            }
        }
        // COM enumeration is not free; while dragging, update the system at
        // ~30 Hz and let the UI value follow the cursor exactly.
        let now = Instant::now();
        if force || now.duration_since(self.mixer_applied_at).as_millis() >= 30 {
            match target {
                MixerTarget::Master => system::set_master_volume(value),
                MixerTarget::App(pid) => system::set_app_volume(pid, value),
            }
            self.mixer_applied_at = now;
        }
        self.dirty = true;
    }

    /// Map a pointer Y to the message scroll offset. The scrollbar thumb is
    /// centred on the cursor while dragging, like a native Windows scrollbar.
    pub fn drag_chat_scroll(&mut self, y: f32) {
        let r = self.chat_scroll_rect;
        if r.h <= 1.0 || self.chat_max_scroll <= 0.5 {
            return;
        }
        let thumb = self
            .chat_scroll_thumb
            .clamp(r.h.min(20.0), r.h.max(1.0));
        let travel = (r.h - thumb).max(1.0);
        let t = ((y - r.y - thumb / 2.0) / travel).clamp(0.0, 1.0);
        self.chat_scroll = t * self.chat_max_scroll;
        self.chat_scroll_target = self.chat_scroll;
        self.chat_follow = t >= 0.999;
        self.dirty = true;
    }

    pub fn drag_chat_hist_scroll(&mut self, y: f32) {
        let r = self.chat_hist_rect;
        if r.h <= 1.0 || self.chat_hist_max_scroll <= 0.5 {
            return;
        }
        let thumb = self
            .chat_hist_thumb
            .clamp(r.h.min(20.0), r.h.max(1.0));
        let travel = (r.h - thumb).max(1.0);
        let t = ((y - r.y - thumb / 2.0) / travel).clamp(0.0, 1.0);
        self.chat_hist_scroll = t * self.chat_hist_max_scroll;
        self.chat_hist_scroll_target = self.chat_hist_scroll;
        self.dirty = true;
    }

    /// Map a pointer Y to the offset of the scrollbar currently grabbed. The
    /// thumb stays centred on the cursor, like a native Windows scrollbar.
    pub fn drag_scroll(&mut self, y: f32) {
        let Some(area) = self.scroll_drag else {
            return;
        };
        let Some((r, saved_thumb)) = self.scroll_geoms[area.idx()] else {
            return;
        };
        if r.h <= 1.0 {
            return;
        }
        let thumb = saved_thumb.clamp(r.h.min(8.0), r.h);
        let travel = (r.h - thumb).max(1.0);
        let t = ((y - r.y - thumb / 2.0) / travel).clamp(0.0, 1.0);
        match area {
            ScrollArea::Settings => {
                self.settings_scroll_target = t * self.settings_max_scroll;
                self.settings_scroll = self.settings_scroll_target;
            }
            ScrollArea::Clip => {
                self.clip_scroll_target = t * self.clip_max_scroll;
                self.clip_scroll = self.clip_scroll_target;
            }
            ScrollArea::Notes => {
                self.note_scroll = t * self.note_max_scroll;
                self.note_follow = false;
            }
            ScrollArea::Picker => {
                self.picker_scroll = t * self.picker_max_scroll;
            }
            ScrollArea::Discord => {
                self.discord_scroll_target = t * self.discord_max_scroll;
                self.discord_scroll = self.discord_scroll_target;
            }
            ScrollArea::Ai => {
                self.ai_scroll_y = t * self.ai_scroll_max;
            }
        }
        self.dirty = true;
    }

    /// Clock shown in the collapsed capsule, already formatted for the chosen
    /// 12/24-hour mode.
    pub fn clock_text(&self) -> String {
        let (h, m, s) = system::local_time();
        self.clock_hm_sec(h, m, s, self.settings.clock_seconds)
    }

    pub fn clock_hm(&self, h: u32, m: u32) -> String {
        self.clock_hm_sec(h, m, 0, false)
    }

    fn clock_hm_sec(&self, h: u32, m: u32, s: u32, seconds: bool) -> String {
        let twelve = match self.settings.time_format {
            TimeFormat::Auto => !self.clock_24,
            TimeFormat::TwentyFour => false,
            TimeFormat::Twelve => true,
        };
        system::format_clock(h, m, s, seconds, twelve)
    }

    /// True when a real media session is actually playing. Paused tracks and
    /// voice-chat apps (filtered out in `media.rs`) keep the island idle.
    pub fn media_active(&self) -> bool {
        self.snap.has && self.snap.playing
    }

    /// Whether the collapsed island should paint the microphone/camera dots.
    /// With `hide_idle_dots` the idle capsule stays clean even under the
    /// cursor; the expanded header still shows who is using the microphone.
    pub fn show_privacy_dots(&self) -> bool {
        !self.settings.hide_idle_dots
    }

    /// Tabs the user has kept enabled, in bar order. Settings is not part of
    /// this list: the gear always stays available.
    pub fn visible_tabs(&self) -> Vec<Tab> {
        Tab::TABS
            .iter()
            .copied()
            .filter(|t| !t.is_hidden(self.settings.hidden_tabs))
            .collect()
    }

    pub fn tab_visible(&self, tab: Tab) -> bool {
        !tab.is_hidden(self.settings.hidden_tabs)
    }

    /// Enable or disable a tab from the appearance page. Hiding the page that
    /// is currently open drops the island back to Settings, and any focused
    /// sub-page is released so a hidden tab cannot keep keyboard focus.
    pub fn toggle_tab(&mut self, tab: Tab) {
        if tab == Tab::Settings {
            return;
        }
        self.settings.hidden_tabs =
            (self.settings.hidden_tabs ^ (1u32 << tab.index())) & 0x1FF;
        let now_hidden = tab.is_hidden(self.settings.hidden_tabs);
        if self.tab == tab && now_hidden {
            self.tab = Tab::Settings;
            self.settings_scroll = 0.0;
            self.settings_scroll_target = 0.0;
            self.toggle_anims.clear();
        }
        if now_hidden {
            match tab {
                Tab::Chat => {
                    self.chat_focused = false;
                    self.chat_history_open = false;
                    self.unfocus_ai();
                }
                Tab::Music => self.mixer_open = false,
                Tab::Notes => self.note_focused = false,
                Tab::Timer => self.timer_input_focused = false,
                Tab::Weather => self.weather_focused = false,
                _ => {}
            }
        }
    }

    /// Target width of the collapsed capsule. With media playing the clock
    /// sits in the middle and the equalizer moves right, so the pill grows just
    /// enough to keep those three groups apart. The microphone app name is not
    /// part of the capsule anymore, so it never widens it.
    pub fn pill_target_w(&self) -> f32 {
        let dots = if self.show_privacy_dots() {
            self.privacy.0 as u32 + self.privacy.1 as u32
        } else {
            0
        };
        if self.media_active() {
            if !self.settings.clock_in_island {
                return PILL_MEDIA_W;
            }
            // From the right edge inwards: 12 px margin, equalizer, 10 px gap,
            // privacy dots (when present), 10 px gap, then half of the clock.
            let text_w = self.clock_text().chars().count() as f32 * 7.3;
            let dots_w = match dots {
                2 => 28.2,
                1 => 13.2,
                _ => 0.0,
            };
            let mut half = 12.0 + EQ_W + 10.0 + text_w / 2.0;
            if dots > 0 {
                half += dots_w + 10.0;
            }
            return (half * 2.0).max(PILL_MEDIA_W).clamp(PILL_MEDIA_W, 380.0);
        }
        let clock = self.settings.clock_in_island;
        let battery = self.settings.battery_in_island && self.battery.is_some();
        if clock {
            // The clock is centred, so both sides need the same clearance.
            // Reserve the battery block on the left and the privacy group on
            // the right, each with a real gap instead of letting the dots hug
            // the time.
            let text_w = self.clock_text().chars().count() as f32 * 7.3;
            let mut half = text_w / 2.0 + 12.0;
            if battery {
                // Battery block (icon + percentage) is ~44 px wide; keep a
                // 10 px gap between it and the clock.
                half = half.max(text_w / 2.0 + 64.0);
            }
            if dots > 0 {
                let dots_w = dots as f32 * 13.2;
                half = half.max(text_w / 2.0 + 12.0 + dots_w + 10.0);
            }
            (half * 2.0).max(80.0).clamp(80.0, 300.0)
        } else if battery {
            let mut w = 100.0;
            if dots > 0 {
                w += 8.0 + dots as f32 * 15.0;
            }
            w.clamp(80.0, 300.0)
        } else {
            PILL_W
        }
    }

    /// Fetch Discord avatars off the UI thread and keep the cache warm.
    fn avatar_tick(&mut self) {
        while let Ok((url, bytes)) = self.avatar_rx.try_recv() {
            self.avatar_pending.remove(&url);
            self.avatar_bytes.insert(url, bytes);
            self.dirty = true;
        }

        let mut want: Vec<String> = Vec::new();
        if !self.discord_snap.guild_icon.is_empty() {
            want.push(self.discord_snap.guild_icon.clone());
        }
        if !self.discord_snap.self_avatar.is_empty() {
            want.push(self.discord_snap.self_avatar.clone());
        }
        for user in &self.discord_snap.users {
            if !user.avatar.is_empty() {
                want.push(user.avatar.clone());
            }
        }
        for url in want {
            if self.avatar_pending.len() >= 8 {
                break;
            }
            if self.avatar_bytes.contains_key(&url) || self.avatar_pending.contains(&url) {
                continue;
            }
            self.avatar_pending.insert(url.clone());
            let tx = self.avatar_tx.clone();
            std::thread::spawn(move || {
                let bytes = ai::get_bytes(&url, 512 * 1024).ok();
                if bytes.is_none() {
                    crate::render::log(&format!("avatar failed: {url}"));
                }
                let _ = tx.send((url, bytes));
            });
        }
    }

    /// Advance the snowfall. Positions are panel-relative, so the same flakes
    /// stretch with the page instead of clustering at the top when a taller tab
    /// opens. Called from `tick` and from snapshot scenes.
    pub fn snow_step(&mut self, dt: f32) {
        if !self.settings.new_year_snow || dt <= 0.0 {
            return;
        }
        let mut seed = self.snow_seed;
        for f in &mut self.snow {
            f.phase += f.freq * dt;
            f.y += f.vy * dt;
            f.x += f.sway * dt * f.phase.sin();
            if f.x < -0.04 {
                f.x += 1.08;
            } else if f.x > 1.04 {
                f.x -= 1.08;
            }
            if f.y > 1.045 {
                *f = Snowflake::spawn(&mut seed, true);
            }
        }
        self.snow_seed = seed;
    }

    pub fn tick(&mut self) {
        let now = Instant::now();
        let dt = (now - self.last).as_secs_f32().clamp(0.0, 0.05);
        self.last = now;
        self.anim_dt = dt;

        // First-run welcome: a timed overlay that dissolves into the pill.
        if self.welcome_active {
            self.welcome_t += dt;
            self.dirty = true;
            if self.welcome_t >= WELCOME_DURATION {
                self.finish_welcome();
            }
        }
        if let Some((_, at)) = self.chat_copied {
            if now.duration_since(at) >= Duration::from_millis(1500) {
                self.chat_copied = None;
                self.dirty = true;
            }
        }
        // Keep the mixer in sync with apps that start/stop playing, but never
        // fight the slider the user is currently dragging.
        if self.mixer_open && self.press.is_none() && now >= self.mixer_refresh_at {
            self.refresh_mixer();
        }

        if now >= self.next_theme_check {
            self.next_theme_check = now + Duration::from_secs(5);
            let clock_24 = system::hour_is_24();
            if clock_24 != self.clock_24 {
                self.clock_24 = clock_24;
                self.dirty = true;
            }
            if self.settings.theme == IslandTheme::Auto {
                let light = system::system_uses_light_theme();
                if light != self.system_light {
                    self.system_light = light;
                    self.dirty = true;
                }
            }
        }

        if now >= self.next_battery {
            self.next_battery = now + Duration::from_secs(20);
            let battery = system::battery_status();
            if battery != self.battery {
                self.battery = battery;
                self.dirty = true;
            }
        }

        // Keyboard layout of the foreground app, shown as a short toast when
        // the user switches input language.
        if now >= self.next_layout {
            self.next_layout = now + Duration::from_millis(300);
            if let Some(code) = system::keyboard_layout_code() {
                if code != self.keyboard_layout {
                    self.keyboard_layout = code.clone();
                    self.toast_keyboard(&code, 1.8);
                    self.dirty = true;
                }
            }
        }

        // VPN country badge: the monitor resolves the exit country off the UI
        // thread; the badge also appears before the lookup completes, showing
        // «VPN» until a two-letter country code is known.
        if now >= self.next_vpn {
            self.next_vpn = now + Duration::from_millis(800);
            let active = self.vpn.active();
            let country = self.vpn.country();
            if country != self.vpn_country || active != self.vpn_active {
                self.vpn_country = country;
                self.vpn_active = active;
                self.dirty = true;
            }
        }

        // Do we need to step aside for one of the selected applications?
        if now >= self.next_hide_check {
            self.next_hide_check = now + Duration::from_millis(400);
            let hide = if self.settings.hide_for_apps && !self.settings.excluded_apps.is_empty() {
                system::foreground_process_name()
                    .map(|name| {
                        self.settings
                            .excluded_apps
                            .iter()
                            .any(|p| p.eq_ignore_ascii_case(&name))
                    })
                    .unwrap_or(false)
            } else {
                false
            };
            if hide != self.hide_for_app {
                self.hide_for_app = hide;
            }
        }

        // Expand after the configured delay even if the cursor stops moving.
        if self.mouse_in && !self.expanded {
            if let Some(since) = self.hover_since {
                let blocked = self
                    .suppress_expand_until
                    .map(|t| now < t)
                    .unwrap_or(false)
                    || self.download_card_active()
                    || self.update_card_active();
                if !blocked
                    && now.duration_since(since).as_millis() >= self.settings.open_delay_ms as u128
                {
                    self.hover_since = None;
                    self.set_expanded(true);
                }
            }
        }

        let (k, d) = if self.expanded { (430.0, 37.0) } else { (330.0, 33.0) };
        let target = if self.expanded { 1.0 } else { 0.0 };
        let old_t = self.t;
        let old_tv = self.tv;
        spring(&mut self.t, &mut self.tv, target, k, d, dt);
        if (self.t - old_t).abs() > 1e-5 || (self.tv - old_tv).abs() > 1e-4 {
            self.dirty = true;
        }

        // Ease the whole island's opacity for the hide-in-game animation.
        // Frame-rate independent, so it looks the same at any refresh rate.
        {
            let fade_target = if self.hide_target { 0.0 } else { 1.0 };
            if self.fade != fade_target {
                let kf = 1.0 - (-dt / 0.10).exp();
                let nf = self.fade + (fade_target - self.fade) * kf;
                self.fade = if (nf - fade_target).abs() < 0.006 {
                    fade_target
                } else {
                    nf
                };
                self.dirty = true;
            }
        }

        // The settings and clipboard pages are taller than the regular panel;
        // grow downward smoothly when they open and shrink back otherwise.
        {
            let target_h = match self.tab {
                Tab::Settings => SETTINGS_PANEL_H,
                Tab::Clip => CLIP_PANEL_H,
                Tab::Timer => TIMER_PANEL_H,
                Tab::Notes => NOTES_PANEL_H,
                Tab::Music => {
                    MUSIC_PANEL_H
                        + if self.settings.dock_enabled {
                            MUSIC_DOCK_H
                        } else {
                            0.0
                        }
                }
                Tab::Files => FILES_PANEL_H,
                Tab::Metrics => metrics_panel_h(self.monitors.len()),
                Tab::Weather => WEATHER_PANEL_H,
                Tab::Chat => self.chat_panel_h,
                Tab::Discord => DISCORD_PANEL_H,
            };
            if (self.panel_h - target_h).abs() > 0.2 {
                let kh = 1.0 - (-dt / 0.11).exp();
                self.panel_h += (target_h - self.panel_h) * kh;
                self.dirty = true;
            } else if self.panel_h != target_h {
                self.panel_h = target_h;
                self.dirty = true;
            }
        }

        let ct = ((self.t - 0.58) / 0.42).clamp(0.0, 1.0);
        let old_c = self.c;
        let old_cv = self.cv;
        spring(&mut self.c, &mut self.cv, ct, 520.0, 42.0, dt);
        if (self.c - old_c).abs() > 1e-5 || (self.cv - old_cv).abs() > 1e-4 {
            self.dirty = true;
        }

        let toast_visible = self.toast_until.map(|u| now < u).unwrap_or(false);
        let toast_target = if toast_visible && self.t < 0.2 { 1.0 } else { 0.0 };
        let old_a = self.toast_a;
        spring(&mut self.toast_a, &mut self.toast_v, toast_target, 420.0, 36.0, dt);
        if (self.toast_a - old_a).abs() > 1e-4 {
            self.dirty = true;
        }
        if self.toast_until.map(|u| now >= u).unwrap_or(false) {
            self.toast_until = None;
            self.dirty = true;
        }
        // Finished downloads: scan the Downloads folder once a second and
        // queue a card for every new stable file.
        for file in self.download_watch.poll(now) {
            self.queue_download(file);
        }
        if self.toast_until.is_none() && self.t < 0.2 && !self.hidden && !self.hide_target {
            if let Some(file) = self.download_queue.pop_front() {
                self.show_download(file);
            }
        }

        // Smooth wheel scrolling: the wheel writes a target, the visible offset
        // eases towards it so long settings/chat pages glide instead of jumping.
        if self.tab == Tab::Settings {
            self.settings_scroll_target = self
                .settings_scroll_target
                .clamp(0.0, self.settings_max_scroll);
            let diff = self.settings_scroll_target - self.settings_scroll;
            if diff.abs() > 0.05 {
                let k = 1.0 - (-dt / 0.055).exp();
                self.settings_scroll += diff * k;
                if (self.settings_scroll_target - self.settings_scroll).abs() < 0.05 {
                    self.settings_scroll = self.settings_scroll_target;
                }
                self.dirty = true;
            } else if self.settings_scroll != self.settings_scroll_target {
                self.settings_scroll = self.settings_scroll_target;
                self.dirty = true;
            }
        }
        if self.tab == Tab::Clip {
            self.clip_scroll_target = self
                .clip_scroll_target
                .clamp(0.0, self.clip_max_scroll);
            let diff = self.clip_scroll_target - self.clip_scroll;
            if diff.abs() > 0.05 {
                let k = 1.0 - (-dt / 0.05).exp();
                self.clip_scroll += diff * k;
                if (self.clip_scroll_target - self.clip_scroll).abs() < 0.05 {
                    self.clip_scroll = self.clip_scroll_target;
                }
                self.dirty = true;
            } else if self.clip_scroll != self.clip_scroll_target {
                self.clip_scroll = self.clip_scroll_target;
                self.dirty = true;
            }
        }
        if self.tab == Tab::Discord {
            self.discord_scroll_target = self
                .discord_scroll_target
                .clamp(0.0, self.discord_max_scroll);
            let diff = self.discord_scroll_target - self.discord_scroll;
            if diff.abs() > 0.05 {
                let k = 1.0 - (-dt / 0.05).exp();
                self.discord_scroll += diff * k;
                if (self.discord_scroll_target - self.discord_scroll).abs() < 0.05 {
                    self.discord_scroll = self.discord_scroll_target;
                }
                self.dirty = true;
            } else if self.discord_scroll != self.discord_scroll_target {
                self.discord_scroll = self.discord_scroll_target;
                self.dirty = true;
            }
        }
        if self.tab == Tab::Chat {
            if self.chat_history_open {
                self.chat_hist_scroll_target = self
                    .chat_hist_scroll_target
                    .clamp(0.0, self.chat_hist_max_scroll);
                let diff = self.chat_hist_scroll_target - self.chat_hist_scroll;
                if diff.abs() > 0.05 {
                    let k = 1.0 - (-dt / 0.065).exp();
                    self.chat_hist_scroll += diff * k;
                    if (self.chat_hist_scroll_target - self.chat_hist_scroll).abs() < 0.05 {
                        self.chat_hist_scroll = self.chat_hist_scroll_target;
                    }
                    self.dirty = true;
                } else if self.chat_hist_scroll != self.chat_hist_scroll_target {
                    self.chat_hist_scroll = self.chat_hist_scroll_target;
                    self.dirty = true;
                }
            } else if self.chat_follow {
                self.chat_scroll_target = self.chat_max_scroll;
                if (self.chat_scroll - self.chat_max_scroll).abs() > 0.01 {
                    self.chat_scroll = self.chat_max_scroll;
                    self.dirty = true;
                }
            } else {
                if self.chat_scroll >= f32::MAX / 2.0 {
                    self.chat_scroll = self.chat_max_scroll;
                }
                self.chat_scroll_target = self.chat_scroll_target.clamp(0.0, self.chat_max_scroll);
                let diff = self.chat_scroll_target - self.chat_scroll;
                if diff.abs() > 0.05 {
                    let k = 1.0 - (-dt / 0.065).exp();
                    self.chat_scroll += diff * k;
                    if (self.chat_scroll_target - self.chat_scroll).abs() < 0.05 {
                        self.chat_scroll = self.chat_scroll_target;
                    }
                    self.dirty = true;
                } else if self.chat_scroll != self.chat_scroll_target {
                    self.chat_scroll = self.chat_scroll_target;
                    self.dirty = true;
                }
            }
        }

        // Mixer slide-out and per-column hover easing.
        let mixer_target = if self.mixer_open { 1.0 } else { 0.0 };
        if (self.mixer_t - mixer_target).abs() > 1e-4 {
            let k = 1.0 - (-dt / 0.13).exp();
            self.mixer_t += (mixer_target - self.mixer_t) * k;
            if (self.mixer_t - mixer_target).abs() < 0.002 {
                self.mixer_t = mixer_target;
            }
            self.dirty = true;
        }
        if self.mixer_open || self.mixer_t > 0.005 {
            let hovered = match self.hover {
                Some(Hit::MixerHover(t)) => Some(t),
                _ => None,
            };
            let mut targets = vec![MixerTarget::Master];
            targets.extend(self.mixer_apps.iter().map(|a| MixerTarget::App(a.pid)));
            self.mixer_glow.retain(|(t, _)| targets.contains(t));
            let k = 1.0 - (-dt / 0.10).exp();
            for target in targets {
                let want = if hovered == Some(target) { 1.0 } else { 0.0 };
                let mut glow = self
                    .mixer_glow
                    .iter()
                    .find(|(t, _)| *t == target)
                    .map(|(_, v)| *v)
                    .unwrap_or(0.0);
                if (glow - want).abs() > 0.001 {
                    glow += (want - glow) * k;
                    if (glow - want).abs() < 0.002 {
                        glow = want;
                    }
                    if let Some(slot) = self.mixer_glow.iter_mut().find(|(t, _)| *t == target) {
                        slot.1 = glow;
                    } else {
                        self.mixer_glow.push((target, glow));
                    }
                    self.dirty = true;
                }
            }
        }

        // media snapshot + equalizer
        {
            let s = self.media.shared.lock().unwrap();
            if s.version != self.snap_version {
                self.snap_version = s.version;
                self.snap = s.clone();
                self.dirty = true;
            }
        }

        let target_w = self.pill_target_w();
        let old_w = self.pill_w;
        self.pill_w += (target_w - self.pill_w) * (1.0 - (-dt * 12.0).exp());
        if (self.pill_w - old_w).abs() > 0.01 {
            self.dirty = true;
        }

        self.bars += dt;
        if now >= self.next_audio {
            // Enumerating sessions (to skip Discord/TeamSpeak) is heavier than
            // the old cached master meter, so sample at ~30 Hz.
            self.next_audio = now + Duration::from_millis(33);
            if self.media_active() {
                self.peak = system::non_voice_peak().unwrap_or(0.0);
            } else {
                self.peak *= 0.85;
            }
        }
        let spectrum = if self.media_active() {
            crate::spectrum::set_active(true);
            crate::spectrum::levels()
        } else {
            crate::spectrum::set_active(false);
            None
        };
        let gain = self.settings.eq_gain as f32 / 100.0;
        let mut levels = [0.0f32; EQ_BARS];
        let audible;
        if let Some(bands) = spectrum {
            // The FFT gives relative amplitudes: bass is much hotter than the
            // air band. Normalise against a slowly decaying reference so every
            // band gets its own travel, then map to dB so quiet bands are still
            // visible. `loud` scales the whole group with the actual level, so
            // quiet passages sit low and beats slam the bars up.
            let loudest = bands.iter().copied().fold(0.0f32, f32::max);
            self.eq_ref = (self.eq_ref * (-dt * 0.45).exp())
                .max(loudest)
                .max(0.0008);
            audible = loudest > 0.0006;
            if audible {
                let loud = (loudest / SPEC_FULL).clamp(0.0, 1.0).powf(0.65);
                for i in 0..EQ_BARS {
                    let rel = (bands[i] / self.eq_ref).clamp(1e-5, 1.0);
                    let db = 20.0 * rel.log10() + BAND_TILT_DB[i];
                    let shape = ((db + 42.0) / 42.0).clamp(0.0, 1.0);
                    levels[i] = shape * loud * gain;
                }
            }
        } else {
            // Capture unavailable: fall back to the loudness meter so the bars
            // still move instead of freezing.
            audible = self.peak > 0.002;
            let level = if audible {
                (self.peak.sqrt() * 4.0).clamp(0.0, 1.0)
            } else {
                0.0
            };
            for i in 0..EQ_BARS {
                levels[i] = level * EQ_REACH[i] * gain;
            }
        }
        let mut eq_changed = false;
        for i in 0..EQ_BARS {
            let target = if audible {
                (EQ_IDLE[i] + (EQ_MAX_H - EQ_IDLE[i]) * levels[i])
                    .clamp(EQ_IDLE[i], EQ_MAX_H)
            } else {
                EQ_IDLE[i]
            };
            let rate = if target > self.eq[i] {
                EQ_ATTACK[i]
            } else {
                EQ_DECAY[i]
            };
            let next = self.eq[i] + (target - self.eq[i]) * (1.0 - (-dt * rate).exp());
            if (next - self.eq[i]).abs() > 0.01 {
                self.eq[i] = next;
                eq_changed = true;
            } else {
                self.eq[i] = target;
            }
        }
        if (audible || eq_changed) && now >= self.next_eq {
            self.next_eq = now + Duration::from_millis(15);
            self.dirty = true;
        }

        // Ease the equalizer colour toward the cover's accent hue.
        {
            let (th, ts, tv) = self.eq_target;
            let mut dh = th - self.eq_h;
            if dh > 180.0 {
                dh -= 360.0;
            } else if dh < -180.0 {
                dh += 360.0;
            }
            let kc = 1.0 - (-dt / 0.30).exp();
            let nh = (self.eq_h + dh * kc).rem_euclid(360.0);
            let ns = self.eq_s + (ts - self.eq_s) * kc;
            let nv = self.eq_v + (tv - self.eq_v) * kc;
            if (nh - self.eq_h).abs() > 0.05
                || (ns - self.eq_s).abs() > 0.001
                || (nv - self.eq_v).abs() > 0.001
            {
                self.eq_h = nh;
                self.eq_s = ns;
                self.eq_v = nv;
                self.dirty = true;
            } else {
                self.eq_h = th;
                self.eq_s = ts;
                self.eq_v = tv;
            }
        }
        // keep the progress bar moving even when the track is silent
        if self.snap.playing && now >= self.next_progress {
            self.next_progress = now + Duration::from_millis(33);
            self.dirty = true;
        }

        // privacy (mic / camera)
        if now >= self.next_privacy {
            self.next_privacy = now + Duration::from_millis(500);
            let (mic, app) = system::microphone_status();
            let p = (
                mic,
                self.camera.in_use() || system::consent_active("webcam"),
            );
            if p != self.privacy || app != self.mic_app {
                self.privacy = p;
                self.mic_app = app;
                self.dirty = true;
            }
        }

        // cpu / ram / network
        if now >= self.next_metrics {
            self.next_metrics = now + Duration::from_millis(1000);
            self.sampler.sample();
            self.dirty = true;
        }

        self.weather_tick(now);
        self.update_tick(now);

        // Discord voice state is polled from the worker's shared snapshot.
        if now >= self.next_discord {
            self.next_discord = now + Duration::from_millis(180);
            match self.discord.poll_auth() {
                Some(discord::AuthEvent::Token(t)) => {
                    self.settings.discord_token = t.access;
                    self.settings.discord_refresh = t.refresh;
                    self.settings.discord_expires = t.expires_at;
                    self.save();
                    self.dirty = true;
                }
                Some(discord::AuthEvent::Revoked) => {
                    if !self.settings.discord_token.is_empty() {
                        self.settings.discord_token.clear();
                        self.settings.discord_refresh.clear();
                        self.settings.discord_expires = 0;
                        self.save();
                        self.dirty = true;
                    }
                }
                None => {}
            }
            let snap = self.discord.snapshot();
            if snap != self.discord_snap {
                self.discord_snap = snap;
                self.dirty = true;
            }
            self.avatar_tick();
        }
        // Holiday snowfall: advance at ~30 fps while the expanded page is on
        // screen. The collapsed island keeps its lights but no flakes.
        if now >= self.next_snow {
            self.next_snow = now + Duration::from_millis(33);
            if self.settings.new_year_snow
                && self.expanded
                && self.c > 0.02
                && !self.welcome_active
            {
                let sdt = now
                    .saturating_duration_since(self.last_snow)
                    .as_secs_f32()
                    .clamp(0.0, 0.08);
                self.snow_step(sdt);
                self.dirty = true;
            }
            self.last_snow = now;
        }
        // timers
        if let Some(end) = self.timer_end {
            let sec = (end.saturating_duration_since(now)).as_secs() as i64;
            if sec != self.last_timer_sec {
                self.last_timer_sec = sec;
                self.dirty = true;
            }
            if now >= end {
                self.timer_end = None;
                let task = self.timer_task.take();
                let clock = self.timer_clock.take();
                self.set_expanded(false);
                // Keep the little island visible as an alert instead of letting
                // the cursor hovering over the panel re-open it immediately.
                self.suppress_expand_until = Some(now + Duration::from_millis(3200));
                let clock_s = clock.map(|(h, m)| self.clock_hm(h, m));
                if let Some(task) = task {
                    let sub = match &clock_s {
                        Some(c) => format!("{} · время вышло", c),
                        None => "Время вышло".to_string(),
                    };
                    self.toast2(&task, &sub, 6.0);
                    let detail = match &clock_s {
                        Some(c) => format!("{} — {}", c, task),
                        None => task.clone(),
                    };
                    self.pending_notification = Some(("Таймер".to_string(), detail));
                } else {
                    self.toast2("Таймер завершён", "Время вышло", 5.0);
                    self.pending_notification =
                        Some(("Таймер".to_string(), "Таймер завершён".to_string()));
                }
                system::play_notification_sound();
                self.dirty = true;
            }
        }

        if let Some(t0) = self.suppress_expand_until {
            if now >= t0 {
                self.suppress_expand_until = None;
            }
        }

        // keep the field's caret blinking even when nothing else animates
        if self.timer_input_focused || self.note_focused || self.chat_focused || self.ai_focus.is_some() {
            self.dirty = true;
        }

        // drain progress from the agent worker
        if let Some(rx) = self.agent_rx.take() {
            let mut finished = false;
            let mine = self.agent_chat_id == self.chat_id;
            loop {
                match rx.try_recv() {
                    Ok(agent::Event::Assistant { text, calls }) => {
                        if mine && (!text.trim().is_empty() || !calls.is_empty()) {
                            self.chat.push(ChatMsg::assistant_turn(text, &calls));
                        }
                        self.dirty = true;
                    }
                    Ok(agent::Event::Tool {
                        id,
                        summary,
                        ok,
                        text,
                    }) => {
                        if mine {
                            self.chat.push(ChatMsg::tool_result(id, summary, ok, text));
                        }
                        self.dirty = true;
                    }
                    Ok(agent::Event::Approval(req)) => {
                        if mine {
                            self.pending_approval = Some(req);
                        }
                        self.dirty = true;
                    }
                    Ok(agent::Event::Error(err)) => {
                        if mine {
                            self.chat_error = Some(err.clone());
                            self.chat.push(ChatMsg::assistant(format!("Не получилось: {err}")));
                        }
                        self.dirty = true;
                    }
                    Ok(agent::Event::Done) => {
                        finished = true;
                        break;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        finished = true;
                        break;
                    }
                }
            }
            if finished {
                let notify = mine && self.chat_pending;
                self.agent_rx = None;
                self.agent_cancel = None;
                self.approvals_tx = None;
                self.agent_chat_id = 0;
                self.pending_approval = None;
                self.chat_pending = false;
                self.persist_chat();
                if notify {
                    if self.chat_error.is_none() {
                        self.toast_ok2("Готово", "Нейросеть ответила", 4.0);
                        self.pending_notification =
                            Some(("Готово".to_string(), "Нейросеть ответила".to_string()));
                        system::play_ai_done_sound();
                    } else {
                        self.toast2("Ошибка ИИ", "Ответ не получен", 4.0);
                        self.pending_notification =
                            Some(("Ошибка ИИ".to_string(), "Ответ не получен".to_string()));
                    }
                }
                self.dirty = true;
            } else {
                self.agent_rx = Some(rx);
            }
        }
        if self.chat_pending && now >= self.next_chat_anim {
            // Animate the "thinking" dots without redrawing at full rate.
            self.next_chat_anim = now + Duration::from_millis(80);
            self.dirty = true;
        }

        // Shape and skin morphs. The notch eases flush with the screen edge and
        // the jelly deformation grows in (and fades back out) instead of
        // snapping when the picker is used.
        let shape_target = if self.settings.shape == IslandShape::Notch { 1.0 } else { 0.0 };
        let skin_target = if self.settings.skin == IslandSkin::Liquid { 1.0 } else { 0.0 };
        let mut morphing = ease_toward(&mut self.shape_t, shape_target, dt, 9.0);
        morphing |= ease_toward(&mut self.skin_t, skin_target, dt, 6.0);
        if morphing {
            self.dirty = true;
        }

        self.liquid_tick(dt);

        // auto collapse after the cursor leaves, unless the user is typing
        if !self.mouse_in
            && !self.timer_input_focused
            && !self.note_focused
            && !self.chat_focused
            && self.ai_focus.is_none()
            && self.pending_approval.is_none()
            && !self.dialog_open
        {
            if let Some(t0) = self.leave_at {
                if now >= t0 {
                    self.leave_at = None;
                    if self.expanded {
                        self.set_expanded(false);
                    }
                }
            }
        } else if self.timer_input_focused
            || self.note_focused
            || self.chat_focused
            || self.ai_focus.is_some()
            || self.pending_approval.is_some()
            || self.dialog_open
        {
            self.leave_at = None;
        }
    }

    /// Remember the cursor position in logical client coordinates. Called both
    /// from WM_MOUSEMOVE and from the main loop's global cursor poll, so the
    /// jelly still reacts when the pointer is just outside the opaque body.
    pub fn set_pointer(&mut self, x: f32, y: f32) {
        self.pointer = Some((x, y));
    }

    /// The liquid skin ignores presses on purpose: clicking a control must not
    /// dent the whole island or move the hitboxes under the cursor. Hover and
    /// music still animate the jelly through `liquid_tick`.
    pub fn liquid_poke(&mut self, _x: f32, _y: f32) {
        // Deliberately empty. `liquid_release` stays as a no-op safety net.
    }

    /// Let go of the jelly: the dent springs back and overshoots outward, which
    /// reads as a rebound wave rather than a linear fade.
    pub fn liquid_release(&mut self) {
        if !self.liquid.held {
            return;
        }
        let l = &mut self.liquid;
        l.held = false;
        l.poke_v = l.poke_v.min(-7.5);
        l.squash_v += 1.6;
        l.energy = 1.0;
        l.phase += 1.15;
        self.dirty = true;
    }

    /// Snapshot scenes switch shape/skin instantly instead of easing.
    pub fn set_shape_now(&mut self, shape: IslandShape) {
        self.settings.shape = shape;
        self.shape_t = if shape == IslandShape::Notch { 1.0 } else { 0.0 };
    }

    /// Snapshot scenes switch shape/skin instantly instead of easing.
    pub fn set_skin_now(&mut self, skin: IslandSkin) {
        self.settings.skin = skin;
        self.skin_t = if skin == IslandSkin::Liquid { 1.0 } else { 0.0 };
    }

    fn liquid_tick(&mut self, dt: f32) {
        // Keep simulating while the jelly is fading out so the deformation
        // shrinks smoothly instead of snapping to a plain capsule.
        if self.settings.skin != IslandSkin::Liquid && self.skin_t <= 0.001 {
            self.liquid = Liquid::default();
            return;
        }
        let dt = dt.clamp(0.0, 0.033);
        if dt <= 0.0 {
            return;
        }
        // Safety net: if the button was released over another window no event
        // reached us, so the dent would otherwise stay pressed forever.
        if self.liquid.held && !system::left_button_down() {
            self.liquid_release();
        }
        let tv = self.tv;
        let (px, py, pw, ph, _) = self.panel_geom();
        let cx = px + pw * 0.5;
        let cy = py + ph * 0.5;

        let mut prox = 0.0f32;
        let mut nx = 0.0f32;
        let mut ny = 0.0f32;
        let mut inside = false;
        let mut stir = 0.0f32;

        if let Some((mx, my)) = self.pointer {
            let qx = mx.clamp(px, px + pw);
            let qy = my.clamp(py, py + ph);
            let dist = ((mx - qx).powi(2) + (my - qy).powi(2)).sqrt();
            inside = dist < 0.5;
            prox = if inside {
                1.0
            } else {
                (1.0 - dist / 64.0).clamp(0.0, 1.0)
            };
            nx = ((mx - cx) / (pw * 0.5 + 24.0)).clamp(-1.2, 1.2);
            ny = ((my - cy) / (ph * 0.5 + 24.0)).clamp(-1.2, 1.2);
            if self.liquid.has_last {
                let vx = (mx - self.liquid.last_x) / dt;
                let vy = (my - self.liquid.last_y) / dt;
                let speed = (vx * vx + vy * vy).sqrt();
                stir = (speed / 1200.0).clamp(0.0, 1.0) * prox.max(0.25);
            }
            self.liquid.last_x = mx;
            self.liquid.last_y = my;
            self.liquid.has_last = true;
        } else {
            self.liquid.has_last = false;
        }

        let l = &mut self.liquid;
        // Ripples calm down quickly when the cursor is gone, and keep only a
        // faint idle shimmer while it rests on the island.
        let decay = (-dt * if prox > 0.02 { 1.4 } else { 2.6 }).exp();
        let floor = prox * 0.22;
        l.energy = (l.energy * decay).max(floor).max(stir);
        if l.energy < 0.002 && prox == 0.0 {
            l.energy = 0.0;
        }
        l.phase += dt * (1.15 + l.energy * 3.4);

        // While pressed the dent holds its depth; after release the same spring
        // carries it back past zero for the rebound.
        let poke_target = if l.held { 0.86 } else { 0.0 };
        let squash_target = if l.held { 0.036 } else { 0.0 };
        spring(&mut l.squash, &mut l.squash_v, squash_target, 220.0, 14.0, dt);
        spring(&mut l.poke, &mut l.poke_v, poke_target, 300.0, 18.0, dt);
        spring(
            &mut l.tilt,
            &mut l.tilt_v,
            (nx * 0.022 * prox).clamp(-0.04, 0.04),
            130.0,
            14.0,
            dt,
        );
        spring(&mut l.lean_x, &mut l.lean_x_v, nx * 4.2 * prox, 90.0, 13.0, dt);
        spring(
            &mut l.lean_y,
            &mut l.lean_y_v,
            ny * 2.6 * prox,
            90.0,
            13.0,
            dt,
        );
        // Opening/closing the island pulls the blob tall and thin (then wide
        // and flat on the way back) instead of just lerping the rectangle.
        let stretch_target = (tv * 0.014).clamp(-0.05, 0.05);
        spring(&mut l.stretch, &mut l.stretch_v, stretch_target, 150.0, 13.0, dt);
        let pull_target = if inside { 0.0 } else { prox * 1.5 };
        spring(&mut l.pull, &mut l.pull_v, pull_target, 170.0, 15.0, dt);

        let moving = l.energy > 0.008
            || l.poke.abs() > 0.008
            || l.squash.abs() > 0.0015
            || l.tilt.abs() > 0.0015
            || l.lean_x.abs() > 0.05
            || l.lean_y.abs() > 0.05
            || l.pull.abs() > 0.02
            || l.stretch.abs() > 0.001
            || l.held;
        if moving {
            let now = Instant::now();
            if now >= self.next_liq {
                // ~125 fps on a high-refresh display; 15 ms looked steppy.
                self.next_liq = now + Duration::from_millis(8);
                self.dirty = true;
            }
        }
    }

    pub fn panel_geom(&self) -> (f32, f32, f32, f32, f32) {        let e = self.t.clamp(0.0, 1.0);
        let collapsed_w = lerp(self.pill_w, self.toast_w, self.toast_a.clamp(0.0, 1.0));
        let w = lerp(collapsed_w, self.panel_w(), e);
        let ta = self.toast_a.clamp(0.0, 1.0);
        let collapsed_h = lerp(PILL_H, TOAST_H, ta);
        let collapsed_r = lerp(PILL_H / 2.0, TOAST_H / 2.0, ta);
        let h = lerp(collapsed_h, self.panel_h, e);
        let r = lerp(collapsed_r, 27.0, e);
        let x = (self.win_w() - w) / 2.0;
        // The notch morph slides the body up to the screen edge; the liquid
        // skin follows the same path so it can be notched too.
        let y = PAD_TOP * (1.0 - self.shape_t.clamp(0.0, 1.0));
        if self.welcome_active {
            // The greeting lives on a slightly larger version of the island
            // itself, which then contracts back to the normal pill as the
            // clock, icons and equalizer fade in.
            let intro = smooth01((self.welcome_t / 0.52).clamp(0.0, 1.0));
            let reveal = smooth01(((self.welcome_t - 2.80) / 0.70).clamp(0.0, 1.0));
            let ww = 344.0 * (0.78 + 0.22 * intro);
            let full_h = 60.0;
            let wh = full_h * (0.58 + 0.42 * intro);
            let ww = lerp(ww, self.pill_target_w(), reveal);
            let wh = lerp(wh, collapsed_h, reveal);
            let xw = (self.win_w() - ww) / 2.0;
            // Grow from the centre, then settle on the normal pill top.
            let yw = lerp(y + (full_h - wh) * 0.5, y, reveal);
            return (xw, yw, ww, wh, wh / 2.0);
        }
        (x, y, w, h, r)
    }

    /// Height of the layered window needed to show the current panel plus its
    /// shadow. The window is presented at this height so the transparent area
    /// below the panel never grows larger than necessary.
    pub fn window_h(&self) -> f32 {
        let (_, y, _, h, _) = self.panel_geom();
        (y + h + SHADOW_MARGIN).max(WIN_H)
    }

    /// Width of the expanded panel, widened by the settings slider.
    pub fn panel_w(&self) -> f32 {
        PANEL_W * (self.settings.width.clamp(100, 160) as f32 / 100.0)
    }

    /// Logical width of the window that centres the island. A wider panel gets
    /// a wider window so the extra pixels are drawn instead of clipped.
    pub fn win_w(&self) -> f32 {
        WIN_W.max(self.panel_w() + 40.0)
    }

    /// Extra width taken by the mixer card sliding out to the right.
    pub fn mixer_extra(&self) -> f32 {
        MIXER_W * self.mixer_t.clamp(0.0, 1.0)
    }

    /// Window width for `present_size`: the normal island plus the mixer.
    pub fn window_w(&self) -> f32 {
        self.win_w() + self.mixer_extra()
    }

    pub fn mixer_glow_of(&self, target: MixerTarget) -> f32 {
        self.mixer_glow
            .iter()
            .find(|(t, _)| *t == target)
            .map(|(_, v)| *v)
            .unwrap_or(0.0)
    }

    pub fn hit_at(&self, x: f32, y: f32) -> Option<Hit> {        for (hit, r) in self.hits.iter().rev() {
            if r.contains(x, y) {
                return Some(*hit);
            }
        }
        None
    }

    pub fn on_wheel(&mut self, delta: i32) {
        if !self.expanded {
            return;
        }
        let delta = (delta as f32 / 120.0).clamp(-4.0, 4.0);
        if self.picker.is_some() {
            self.picker_scroll =
                (self.picker_scroll - delta * 42.0).clamp(0.0, self.picker_max_scroll);
            self.dirty = true;
        } else if self.tab == Tab::Settings {
            self.settings_scroll_target =
                (self.settings_scroll_target - delta * 48.0).clamp(0.0, self.settings_max_scroll);
            self.dirty = true;
        } else if self.tab == Tab::Clip {
            self.clip_scroll_target =
                (self.clip_scroll_target - delta * 58.0).clamp(0.0, self.clip_max_scroll);
            self.dirty = true;
        } else if self.tab == Tab::Notes {
            let over_pills = self
                .pointer
                .map(|(mx, my)| self.note_pills_rect.contains(mx, my))
                .unwrap_or(false);
            if over_pills && !self.notes.is_empty() {
                // The pill row scrolls by moving the selection; the renderer
                // auto-reveals the active pill.
                let step = if delta > 0.0 {
                    -1i32
                } else {
                    1i32
                };
                let n = self.notes.len() as i32;
                let next = (self.note_sel as i32 + step).clamp(0, n - 1) as usize;
                if next != self.note_sel {
                    self.note_sel = next;
                    self.note_scroll = 0.0;
                    self.note_follow = true;
                    self.note_edit = Sel::at(
                        self.notes
                            .get(next)
                            .map(|n| char_len(&n.text))
                            .unwrap_or(0),
                    );
                }
            } else {
                self.note_scroll =
                    (self.note_scroll - delta * 46.0).clamp(0.0, self.note_max_scroll);
                self.note_follow = false;
            }
            self.dirty = true;
        } else if self.tab == Tab::Discord {
            let over_list = self
                .pointer
                .map(|(mx, my)| self.discord_list_rect.contains(mx, my))
                .unwrap_or(false);
            if over_list && self.discord_max_scroll > 0.0 {
                self.discord_scroll_target = (self.discord_scroll_target - delta * 52.0)
                    .clamp(0.0, self.discord_max_scroll);
                self.dirty = true;
            }
        } else if self.tab == Tab::Chat {
            if self.chat_history_open {
                self.chat_hist_scroll_target = (self.chat_hist_scroll_target - delta * 44.0)
                    .clamp(0.0, self.chat_hist_max_scroll);
            } else {
                // While following, the target is a sentinel (f32::MAX); anchor
                // it to the real offset before applying the wheel so that the
                // first notch up starts from the bottom instead of being
                // swallowed by MAX minus a few hundred pixels.
                if self.chat_follow || self.chat_scroll_target >= f32::MAX / 2.0 {
                    self.chat_scroll_target = if self.chat_scroll >= f32::MAX / 2.0 {
                        self.chat_max_scroll
                    } else {
                        self.chat_scroll
                    };
                }
                let target =
                    (self.chat_scroll_target - delta * 52.0).clamp(0.0, self.chat_max_scroll);
                self.chat_scroll_target = target;
                // Re-attach to the bottom only when the smooth scroll actually
                // reaches it; otherwise a long reply keeps the user's place.
                self.chat_follow = target >= self.chat_max_scroll - 0.5;
            }
            self.dirty = true;
        }
    }

    pub(crate) fn save(&self) {
        system::save_settings(&self.settings);
    }

    /// Ask the main loop to open the detached settings window. The island
    /// folds back into its capsule so the window does not overlap it.
    pub fn request_settings(&mut self, section: SettingsSection) {
        self.settings_request = Some(section);
        self.set_expanded(false);
        self.dirty = true;
    }

    /// Percent chosen with the "Размер" slider in the settings window.
    pub fn apply_ui_scale_pct(&mut self, pct: u32) {
        self.settings.ui_scale = pct.clamp(80, 200);
        self.commit_ui_scale();
        self.dirty = true;
    }

    /// Percent chosen with the "Ширина" slider in the settings window.
    pub fn apply_width_pct(&mut self, pct: u32) {
        self.settings.width = pct.clamp(100, 160);
        self.save();
        self.dirty = true;
    }

    pub fn apply_opacity_pct(&mut self, pct: u32) {
        self.settings.opacity = pct.clamp(40, 100);
        self.save();
        self.dirty = true;
    }

    /// Start a forecast request on a worker thread. Only one request is in
    /// flight at a time; the receiver is polled from `weather_tick`.
    pub fn refresh_weather(&mut self) {
        if self.weather_rx.is_some() {
            return;
        }
        let city = self.settings.weather_city.trim().to_string();
        if city.is_empty() {
            self.weather_error = Some("Введите город".to_string());
            self.dirty = true;
            return;
        }
        // A different city means the old forecast no longer belongs on screen;
        // a failed refresh of the same city keeps it visible.
        if self.weather_city_req != city {
            self.weather = None;
        }
        self.weather_city_req = city.clone();
        self.weather_loading = true;
        self.weather_error = None;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(weather::fetch(&city));
        });
        self.weather_rx = Some(rx);
        self.dirty = true;
    }

    /// Poll the worker, retry failed cities later and refresh an old forecast.
    fn weather_tick(&mut self, now: Instant) {
        let incoming = self.weather_rx.as_ref().map(|rx| rx.try_recv());
        match incoming {
            Some(Ok(Ok(fresh))) => {
                self.weather = Some(fresh);
                self.weather_loading = false;
                self.weather_error = None;
                self.weather_rx = None;
                self.weather_next = now + Duration::from_secs(15 * 60);
                self.dirty = true;
            }
            Some(Ok(Err(message))) => {
                self.weather_loading = false;
                self.weather_error = Some(message);
                self.weather_rx = None;
                // Keep the previous forecast on screen; retry the network soon
                // without hammering the API in a loop.
                self.weather_next = now + Duration::from_secs(45);
                self.dirty = true;
            }
            Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                self.weather_loading = false;
                self.weather_error = Some("Соединение прервано".to_string());
                self.weather_rx = None;
                self.weather_next = now + Duration::from_secs(45);
                self.dirty = true;
            }
            _ => {}
        }

        let city = self.settings.weather_city.trim().to_string();
        if !city.is_empty() && city != self.weather_city_req && !self.weather_focused {
            self.weather_next = now;
        }
        if self.weather_rx.is_none() && now >= self.weather_next {
            self.refresh_weather();
        }

        // A loading spinner and the relative "обновлено" footer need a frame
        // even when nothing else changes.
        let interval = if self.weather_loading {
            Duration::from_millis(50)
        } else if self.tab == Tab::Weather {
            Duration::from_secs(20)
        } else {
            Duration::from_secs(60)
        };
        if now >= self.weather_redraw {
            self.weather_redraw = now + interval;
            if self.tab == Tab::Weather || self.weather_loading {
                self.dirty = true;
            }
        }
    }

    /// True while a newer release is waiting to be installed.
    pub fn update_available(&self) -> bool {
        matches!(self.update_state, update::State::Available(_))
    }

    /// Ask GitHub for a newer release. Only one request is in flight.
    pub fn check_updates(&mut self) {
        if self.update_rx.is_some() || self.update_install_rx.is_some() {
            return;
        }
        let repo = self.settings.update_repo.trim().to_string();
        if repo.is_empty() {
            self.update_state = update::State::Failed(
                "Автопроверка выключена: добавьте update_repo=owner/name в settings.ini".to_string(),
            );
            self.dirty = true;
            return;
        }
        self.update_state = update::State::Checking;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(update::check(&repo));
        });
        self.update_rx = Some(rx);
        self.dirty = true;
    }

    /// Download the found release, swap it with the running exe and restart.
    pub fn install_update(&mut self) {
        let update::State::Available(release) = self.update_state.clone() else {
            return;
        };
        if release.exe_url.is_none() {
            // Zip-only release: the release page has the download.
            self.pending_open = Some(release.page);
            return;
        }
        self.update_state = update::State::Installing;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(update::install(&release));
        });
        self.update_install_rx = Some(rx);
        self.dirty = true;
    }

    /// Open Settings → Обновления (capsule click, tab badge, tray).
    pub fn open_update_page(&mut self) {
        self.tab = Tab::Settings;
        self.settings_section = SettingsSection::Updates;
        self.settings_scroll = 0.0;
        self.settings_scroll_target = 0.0;
        self.toggle_anims.clear();
        self.set_expanded(true);
        self.leave_at = None;
        self.dirty = true;
    }

    fn update_toast(&mut self, version: &str) {
        self.toast_kind = ToastKind::Update;
        self.toast_text = format!("Вышло обновление {version}");
        self.toast_sub = "Нажмите, чтобы установить".to_string();
        self.toast_until = Some(Instant::now() + Duration::from_secs(8));
        self.dirty = true;
    }

    /// Poll the release check, the installer and the periodic re-check.
    fn update_tick(&mut self, now: Instant) {
        let incoming = self.update_rx.as_ref().map(|rx| rx.try_recv());
        match incoming {
            Some(Ok(update::Event::Found(release))) => {
                self.update_rx = None;
                self.next_update_check = now + Duration::from_secs(6 * 60 * 60);
                let version = release.version.clone();
                crate::render::log(&format!("update: found {version}"));
                self.update_state = update::State::Available(release);
                if self.update_notified.as_deref() != Some(version.as_str()) {
                    self.update_notified = Some(version.clone());
                    self.update_toast(&version);
                }
                self.dirty = true;
            }
            Some(Ok(update::Event::None)) => {
                self.update_rx = None;
                self.next_update_check = now + Duration::from_secs(6 * 60 * 60);
                if !self.update_available() {
                    self.update_state = update::State::Idle;
                }
                self.dirty = true;
            }
            Some(Ok(update::Event::Failed(message))) => {
                self.update_rx = None;
                self.next_update_check = now + Duration::from_secs(30 * 60);
                crate::render::log(&format!("update: check failed: {message}"));
                // A failed re-check must not replace a release the user can
                // still install; the error stays in the log until the next try.
                if !self.update_available() {
                    self.update_state = update::State::Failed(message);
                }
                self.dirty = true;
            }
            Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                self.update_rx = None;
                self.next_update_check = now + Duration::from_secs(30 * 60);
                if !self.update_available() {
                    self.update_state =
                        update::State::Failed("Проверка прервана".to_string());
                }
                self.dirty = true;
            }
            _ => {}
        }

        let installing = self.update_install_rx.as_ref().map(|rx| rx.try_recv());
        match installing {
            Some(Ok(Ok(()))) => {
                self.update_install_rx = None;
                crate::render::log("update: exe replaced, restarting");
                // The restart helper waits for this process to exit and then
                // launches the freshly installed build.
                self.quit = true;
            }
            Some(Ok(Err(message))) => {
                self.update_install_rx = None;
                crate::render::log(&format!("update: install failed: {message}"));
                self.update_state = update::State::Failed(message);
                self.dirty = true;
            }
            Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                self.update_install_rx = None;
                self.update_state =
                    update::State::Failed("Установка прервана — попробуйте ещё раз".to_string());
                self.dirty = true;
            }
            _ => {}
        }

        if self.update_rx.is_none()
            && self.update_install_rx.is_none()
            && now >= self.next_update_check
        {
            self.next_update_check = now + Duration::from_secs(6 * 60 * 60);
            self.check_updates();
        }

        // A spinner and the "проверяем/скачиваем" label need a live frame.
        if matches!(
            self.update_state,
            update::State::Checking | update::State::Installing
        ) {
            self.dirty = true;
        }
    }

    fn set_delay_from_x(&mut self, hit: Hit, x: f32) {
        let Some((_, rect)) = self.hits.iter().find(|(h, _)| *h == hit) else {
            return;
        };
        let f = ((x - rect.x) / rect.w.max(1.0)).clamp(0.0, 1.0);
        let (min, max, step, value) = match hit {
            Hit::OpenDelay => (0.0, 1000.0, 50.0, &mut self.settings.open_delay_ms),
            Hit::CloseDelay => (0.0, 2000.0, 50.0, &mut self.settings.close_delay_ms),
            Hit::EqGain => (20.0, 200.0, 5.0, &mut self.settings.eq_gain),
            Hit::IslandOpacity => (40.0, 100.0, 1.0, &mut self.settings.opacity),
            _ => return,
        };
        let raw = min + f * (max - min);
        let ms = ((raw / step).round() * step) as u32;
        if *value != ms {
            *value = ms;
            self.dirty = true;
        }
    }

    /// Map a click/drag on the hue strip to a vivid custom accent.
    fn set_accent_from_x(&mut self, x: f32) {
        let Some((_, rect)) = self.hits.iter().find(|(h, _)| *h == Hit::AccentHue) else {
            return;
        };
        let f = ((x - rect.x) / rect.w.max(1.0)).clamp(0.0, 1.0);
        let hex = Color::from_hsv(f * 360.0, 0.85, 1.0).to_hex();
        if self.settings.accent_color != hex {
            self.settings.accent_color = hex;
            self.dirty = true;
        }
    }

    /// Live preview of the interface-scale slider. The window is resized only
    /// on release (`commit_ui_scale`) so dragging does not rebuild it per pixel.
    fn set_ui_scale_from_x(&mut self, x: f32) {
        let Some((_, rect)) = self.hits.iter().find(|(h, _)| *h == Hit::UiScale) else {
            return;
        };
        let f = ((x - rect.x) / rect.w.max(1.0)).clamp(0.0, 1.0);
        let pct = (((80.0 + f * 120.0) / 5.0).round() * 5.0) as u32;
        let pct = pct.clamp(80, 200);
        if self.settings.ui_scale != pct {
            self.settings.ui_scale = pct;
            self.dirty = true;
        }
    }

    /// Apply the scale chosen on the settings slider to the live window. The
    /// main loop notices `scale` changed and rebuilds the render surface.
    fn commit_ui_scale(&mut self) {
        let target = self.settings.ui_scale.clamp(80, 200);
        self.settings.ui_scale = target;
        if target != self.ui_scale_applied && self.ui_scale_applied > 0 {
            self.scale *= target as f32 / self.ui_scale_applied as f32;
            self.ui_scale_applied = target;
            self.dirty = true;
        }
        self.save();
    }

    /// Live preview of the panel-width slider. Panel and window widths follow
    /// `settings.width` immediately, so the island reflows while dragging.
    fn set_island_width_from_x(&mut self, x: f32) {
        let Some((_, rect)) = self.hits.iter().find(|(h, _)| *h == Hit::IslandWidth) else {
            return;
        };
        let f = ((x - rect.x) / rect.w.max(1.0)).clamp(0.0, 1.0);
        let pct = (((100.0 + f * 60.0) / 2.0).round() * 2.0) as u32;
        let pct = pct.clamp(100, 160);
        if self.settings.width != pct {
            self.settings.width = pct;
            self.dirty = true;
        }
    }

    fn commit_island_width(&mut self) {
        self.settings.width = self.settings.width.clamp(100, 160);
        self.save();
    }

    pub fn on_move(&mut self, x: f32, y: f32) {
        self.mouse_in = true;
        self.pointer = Some((x, y));
        self.leave_at = None;
        // A detached window (settings, native shortcut picker) owns the screen;
        // hovering the island behind it must not unfold the panel.
        if self.dialog_open {
            self.hover = None;
            return;
        }
        if self.welcome_active {
            self.hover = None;
            return;
        }
        let blocked = self
            .suppress_expand_until
            .map(|t| Instant::now() < t)
            .unwrap_or(false)
            // The download card is interactive while collapsed; hovering it to
            // reach the folder button must not grow the island over the card.
            || self.download_card_active();
        if !self.expanded && !blocked {
            let now = Instant::now();
            let since = *self.hover_since.get_or_insert(now);
            if now.duration_since(since).as_millis() >= self.settings.open_delay_ms as u128 {
                self.hover_since = None;
                self.set_expanded(true);
            }
        }
        // Dragging one of the delay sliders updates the value continuously.
        if let Some(pressed) = self.press {
            if matches!(
                pressed,
                Hit::OpenDelay | Hit::CloseDelay | Hit::EqGain | Hit::IslandOpacity
            ) {
                self.set_delay_from_x(pressed, x);
            } else if pressed == Hit::UiScale {
                self.set_ui_scale_from_x(x);
            } else if pressed == Hit::IslandWidth {
                self.set_island_width_from_x(x);
            } else if pressed == Hit::AccentHue {
                self.set_accent_from_x(x);
            }
            match pressed {
                Hit::ChatResize => {
                    if let Some((start_h, start_y)) = self.chat_resize_from {
                        let next = (start_h + (y - start_y))
                            .clamp(CHAT_PANEL_MIN_H, CHAT_PANEL_MAX_H);
                        if (next - self.chat_panel_h).abs() > 0.05 {
                            self.chat_panel_h = next;
                            self.panel_h = next;
                            self.dirty = true;
                        }
                    }
                }
                Hit::ChatScroll => self.drag_chat_scroll(y),
                Hit::ChatHistoryScroll => self.drag_chat_hist_scroll(y),
                Hit::MixerSlider(target) => self.set_mixer_volume(target, y, false),
                Hit::Brightness(i) => self.set_brightness(i, x, false),
                _ => {}
            }
        }
        let h = if self.t > 0.7 { self.hit_at(x, y) } else { None };
        if h != self.hover {
            self.hover = h;
            self.dirty = true;
        }
    }

    pub fn on_leave(&mut self) {
        self.mouse_in = false;
        self.hover_since = None;
        self.liquid_release();
        if self.welcome_active {
            self.hover = None;
            self.leave_at = None;
            return;
        }
        self.leave_at = Some(
            Instant::now() + Duration::from_millis(self.settings.close_delay_ms as u64),
        );
        if self.hover.is_some() {
            self.hover = None;
            self.dirty = true;
        }
    }

    pub fn click(&mut self, x: f32, y: f32) {
        if self.t < 0.5 {
            // The download card is interactive while the pill is collapsed.
            match self.hit_at(x, y) {
                Some(Hit::ToastOpenFolder) => {
                    self.open_download_folder();
                    self.leave_at = None;
                    return;
                }
                Some(Hit::UpdateToast) => {
                    self.open_update_page();
                    return;
                }
                _ => {}
            }
            // While the "update available" capsule is on screen, a click takes
            // the user straight to the Обновить button.
            if self.update_card_active() {
                self.open_update_page();
                return;
            }
            self.set_expanded(true);
            return;
        }
        let hit = self.hit_at(x, y);
        if !matches!(hit, Some(Hit::TimerInput) | Some(Hit::TimerStart)) {
            self.unfocus_timer_input();
        }
        if self.chat_focused && !matches!(hit, Some(Hit::ChatInput) | Some(Hit::ChatSend)) {
            self.unfocus_chat();
        }
        if self.ai_focus.is_some() && !matches!(hit, Some(Hit::AiField(_))) {
            self.unfocus_ai();
        }
        if self.weather_focused && !matches!(hit, Some(Hit::WeatherInput)) {
            self.unfocus_weather();
        }
        if self.note_focused
            && !matches!(
                hit,
                Some(Hit::NoteEditor)
                    | Some(Hit::NoteNew)
                    | Some(Hit::NotePick(_))
                    | Some(Hit::NoteDelete)
                    | Some(Hit::NoteRemind)
            )
        {
            self.note_focused = false;
            self.dirty = true;
        }
        match hit {
            Some(Hit::Tab(t)) => {
                // The gear no longer unfolds an in-island page: it opens the
                // detached settings window and leaves the current tab alone.
                if t == Tab::Settings {
                    self.request_settings(SettingsSection::General);
                    return;
                }
                if t != Tab::Settings || self.picker.is_some() {
                    self.picker = None;
                }
                self.chat_focused = false;
                self.chat_history_open = false;
                self.unfocus_ai();
                if t != Tab::Music {
                    self.mixer_open = false;
                }
                self.tab = t;
                self.dirty = true;
            }
            Some(Hit::WeatherInput) => {
                self.timer_input_focused = false;
                self.note_focused = false;
                self.chat_focused = false;
                self.unfocus_ai();
                self.weather_focused = true;
                self.weather_edit = Sel::at(char_len(&self.settings.weather_city));
                self.leave_at = None;
                self.hover = Some(Hit::WeatherInput);
                self.dirty = true;
            }
            Some(Hit::WeatherWeek(week)) => {
            if self.weather_week != week {
                self.weather_week = week;
                self.dirty = true;
            }
        }
        Some(Hit::WeatherRefresh) => {
                self.unfocus_weather();
                self.weather_next = Instant::now();
                self.refresh_weather();
            }
            Some(Hit::ChatInput) => {
                self.chat_history_open = false;
                self.chat_focused = true;
                self.chat_edit = Sel::at(char_len(&self.chat_input));
                self.leave_at = None;
                self.hover = Some(Hit::ChatInput);
                self.dirty = true;
            }
            Some(Hit::ChatSend) => {
                self.chat_send();
            }
            Some(Hit::ChatNew) => {
                self.new_chat();
            }
            Some(Hit::ChatHistory) => {
                self.persist_chat();
                self.chat_history_open = !self.chat_history_open;
                self.chat_hist_scroll = 0.0;
                self.chat_hist_scroll_target = 0.0;
                self.chat_focused = false;
                self.dirty = true;
            }
            Some(Hit::ChatHistoryClose) => {
                self.chat_history_open = false;
                self.dirty = true;
            }
            Some(Hit::ChatText(_)) => {}
        Some(Hit::ToastOpenFolder) => {
            self.open_download_folder();
        }
        Some(Hit::UpdateNow) => {
            self.install_update();
        }
        Some(Hit::UpdateCheck) => {
            self.check_updates();
        }
        Some(Hit::UpdatePage) => {
            let page = match &self.update_state {
                update::State::Available(release) => Some(release.page.clone()),
                _ => {
                    let repo = self.settings.update_repo.trim();
                    if repo.is_empty() {
                        None
                    } else {
                        Some(format!("https://github.com/{repo}/releases"))
                    }
                }
            };
            if let Some(page) = page {
                self.pending_open = Some(page);
            }
        }
        Some(Hit::UpdateToast) => {}
        Some(Hit::ChatCopy(i)) => {
                let text = self
                    .chat
                    .get(i)
                    .filter(|m| m.role == ChatRole::Assistant)
                    .map(|m| m.text.clone())
                    .unwrap_or_default();
                if !text.trim().is_empty() {
                    system::write_clipboard_text(self.hwnd, &text);
                    self.clipboard_text = text;
                    self.clipboard_time = Some(Instant::now());
                    self.chat_copied = Some((i, Instant::now()));
                    self.dirty = true;
                }
            }
            Some(Hit::ToggleWelcome) => {
                self.start_welcome();
            }
            Some(Hit::ChatPick(i)) => {
                self.open_chat(i);
            }
            Some(Hit::ChatDelete(i)) => {
                self.delete_chat(i);
            }
            Some(Hit::ApprovalAllow) => {
                if let Some(tx) = &self.approvals_tx {
                    let _ = tx.send(true);
                }
                self.pending_approval = None;
                self.dirty = true;
            }
            Some(Hit::ApprovalDeny) => {
                if let Some(tx) = &self.approvals_tx {
                    let _ = tx.send(false);
                }
                self.pending_approval = None;
                self.dirty = true;
            }
            Some(Hit::ChatConfig) => {
                self.request_settings(SettingsSection::Ai);
            }
            Some(Hit::DiscordMic) => {
                self.discord.toggle_mic();
                self.dirty = true;
            }
            Some(Hit::DiscordDeafen) => {
                self.discord.toggle_deafen();
                self.dirty = true;
            }
            Some(Hit::DiscordVoice) => {
                if self.discord_snap.joined {
                    self.discord.set_voice(false);
                } else if !self.discord_snap.last_channel.is_empty() {
                    self.discord.set_voice(true);
                } else {
                    self.toast("Зайди в голосовой канал в Discord", 2.4);
                    self.pending_open = Some("discord://".to_string());
                }
                self.dirty = true;
            }
            Some(Hit::DiscordShare) => {
                self.discord.toggle_screen();
            }
            Some(Hit::DiscordCamera) => {
                self.discord.toggle_video();
            }
            Some(Hit::DiscordConnect) => {
                self.unfocus_ai();
                let id = self.settings.discord_client_id.trim().to_string();
                if id.is_empty() {
                    self.toast("Вставь Application ID", 2.4);
                } else {
                    self.discord.connect(id);
                    self.discord_settings = false;
                    self.toast("Discord: запрашиваем доступ…", 2.4);
                }
                self.dirty = true;
            }
            Some(Hit::DiscordPortal) => {
                self.pending_open = Some(discord::PORTAL_URL.to_string());
            }
            Some(Hit::DiscordOAuth) => {
                let id = self.settings.discord_client_id.trim().to_string();
                if id.is_empty() {
                    self.toast("Сначала вставь Application ID", 2.2);
                    self.pending_open = Some(discord::PORTAL_URL.to_string());
                } else {
                    self.pending_open = Some(discord::oauth_url(&id));
                }
            }
            Some(Hit::DiscordCopyRedirect) => {
                system::write_clipboard_text(self.hwnd, discord::REDIRECT_URI);
                self.toast("http://localhost скопирован", 2.0);
            }
            Some(Hit::DiscordSignOut) => {
                // Disconnect only: keep the stored OAuth token so that
                // "Подключить" reconnects without another consent popup.
                self.discord.sign_out();
                self.discord_settings = false;
                self.toast("Discord отключён", 2.0);
                self.dirty = true;
            }
            Some(Hit::DiscordGear) => {
                self.unfocus_ai();
                self.discord_settings = !self.discord_settings;
                self.dirty = true;
            }
            Some(Hit::SetSettingsSection(section)) => {
                self.settings_section = section;
                self.settings_scroll = 0.0;
                self.settings_scroll_target = 0.0;
                self.toggle_anims.clear();
                self.unfocus_ai();
                self.dirty = true;
            }
            Some(Hit::SetAiMode(mode)) => {
                self.settings.ai_mode = mode;
                self.save();
                self.dirty = true;
            }
            Some(Hit::ToggleAiAgent) => {
                self.settings.ai_agent = !self.settings.ai_agent;
                self.save();
                self.dirty = true;
            }
            Some(Hit::ToggleAiConfirm) => {
                self.settings.ai_confirm = !self.settings.ai_confirm;
                self.save();
                self.dirty = true;
            }
            Some(Hit::AiField(field)) => {
                self.timer_input_focused = false;
                self.note_focused = false;
                self.chat_focused = false;
                self.ai_focus = Some(field);
                self.ai_edit = Sel::at(char_len(self.ai_value(field)));
                self.leave_at = None;
                self.dirty = true;
            }
            Some(Hit::TimerInput) => {
                self.timer_input_focused = true;
                self.timer_edit = Sel::at(char_len(&self.timer_input));
                self.leave_at = None;
                self.hover = Some(Hit::TimerInput);
                self.dirty = true;
            }
            Some(Hit::TimerStart) => {
                self.submit_timer_input();
            }
            Some(Hit::PlayPause) => {
                let _ = self.media.tx.send(Cmd::Toggle);
            }
            Some(Hit::Prev) => {
                let _ = self.media.tx.send(Cmd::Prev);
            }
            Some(Hit::Next) => {
                let _ = self.media.tx.send(Cmd::Next);
            }
            Some(Hit::Seek) => {
                if let Some((_, r)) = self.hits.iter().find(|(h, _)| *h == Hit::Seek) {
                    let f = ((x - r.x) / r.w).clamp(0.0, 1.0) as f64;
                    let _ = self.media.tx.send(Cmd::Seek(f));
                }
            }
            Some(Hit::Chat) => {
                if self.tab_visible(Tab::Chat) {
                    self.tab = Tab::Chat;
                    self.dirty = true;
                }
            }
            Some(Hit::TimerAdd(secs)) => {
                self.timer_end = Some(Instant::now() + Duration::from_secs(secs as u64));
                self.timer_total = secs as f64;
                self.timer_task = None;
                self.timer_clock = None;
                self.last_timer_sec = -1;
                self.dirty = true;
            }
            Some(Hit::TimerCancel) => {
                self.timer_end = None;
                self.timer_task = None;
                self.timer_clock = None;
                self.dirty = true;
            }
            Some(Hit::CopyHist(i)) => {
                if let Some((text, _)) = self.clip_history.get(i).cloned() {
                    if let Some(path) = Self::clip_image_path(&text).map(str::to_string) {
                        if system::write_clipboard_image(self.hwnd, &path) {
                            self.clip_ignore_image = true;
                            self.clipboard_time = Some(Instant::now());
                            self.toast_ok("Скопировано", 2.0);
                        }
                    } else {
                        system::write_clipboard_text(self.hwnd, &text);
                        self.clipboard_text = text;
                        self.clipboard_time = Some(Instant::now());
                        self.toast_ok("Скопировано", 2.0);
                    }
                    self.dirty = true;
                }
            }
            Some(Hit::ClearClip) => {
                for (entry, _) in &self.clip_history {
                    if let Some(path) = Self::clip_image_path(entry) {
                        system::delete_clip_image(path);
                    }
                }
                self.clip_history.clear();
                self.clipboard_text.clear();
                self.clipboard_time = None;
                self.clip_scroll = 0.0;
                self.clip_scroll_target = 0.0;
                self.clip_max_scroll = 0.0;
                self.persist_clipboard();
                self.dirty = true;
            }
            Some(Hit::FileRow(i)) => {
                let Some(path) = self.files.get(i).cloned() else {
                    return;
                };
                let now = Instant::now();
                let double = self
                    .last_file_click
                    .map(|(j, t)| j == i && now.duration_since(t) < Duration::from_millis(420))
                    .unwrap_or(false);
                if double {
                    self.last_file_click = None;
                    // ShellExecuteW runs from the main loop: opening the photo
                    // viewer from inside WM_LBUTTONUP can re-enter the wndproc
                    // while its app state is still borrowed.
                    self.pending_open = Some(path);
                } else {
                    self.last_file_click = Some((i, now));
                    if system::write_clipboard_files(self.hwnd, std::slice::from_ref(&path)) {
                        self.toast("Файл скопирован", 2.0);
                    }
                }
                self.dirty = true;
            }
            Some(Hit::FileDelete(i)) => {
                if i < self.files.len() {
                    self.files.remove(i);
                    self.last_file_click = None;
                    self.file_drag = None;
                    self.file_page = self.file_page.min(self.file_page_count().saturating_sub(1));
                    self.toast("Файл убран", 2.0);
                    self.dirty = true;
                }
            }
            Some(Hit::FilePrev) => {
                if self.file_page > 0 {
                    self.file_page -= 1;
                    self.dirty = true;
                }
            }
            Some(Hit::FileNext) => {
                let pages = self.file_page_count();
                if self.file_page + 1 < pages {
                    self.file_page += 1;
                    self.dirty = true;
                }
            }
            Some(Hit::FileClear) => {
                if !self.files.is_empty() {
                    self.files.clear();
                    self.file_page = 0;
                    self.file_drag = None;
                    self.last_file_click = None;
                    self.toast("Полка очищена", 2.0);
                    self.dirty = true;
                }
            }
            Some(Hit::FileDragAll) => {
                // The actual OLE drag starts on mouse-down in `main.rs`; a plain
                // click must not also copy the files to the clipboard.
            }
            Some(Hit::Brightness(_)) => {}
            Some(Hit::NoteNew) => {
                let mut id = system::new_note_id();
                while self.notes.iter().any(|n| n.id == id) {
                    id += 1;
                }
                self.notes.push(system::Note {
                    id,
                    text: String::new(),
                });
                self.note_sel = self.notes.len() - 1;
                self.note_focused = true;
                self.note_scroll = 0.0;
                self.note_follow = true;
                self.note_edit = Sel::default();
                self.leave_at = None;
                self.toast("Новая заметка", 1.6);
                self.dirty = true;
            }
            Some(Hit::NotePick(i)) => {
                if i < self.notes.len() {
                    self.note_sel = i;
                    self.note_scroll = 0.0;
                    self.note_follow = true;
                    self.note_edit = Sel::at(
                        self.notes
                            .get(i)
                            .map(|n| char_len(&n.text))
                            .unwrap_or(0),
                    );
                    self.dirty = true;
                }
            }
            Some(Hit::NoteEditor) => {
                self.note_focused = true;
                self.note_edit = Sel::at(
                    self.notes
                        .get(self.note_sel)
                        .map(|n| char_len(&n.text))
                        .unwrap_or(0),
                );
                self.leave_at = None;
                self.note_follow = true;
                self.dirty = true;
            }
            Some(Hit::NoteRemind) => {
                if let Some(title) = self.current_note_title() {
                    self.timer_end = Some(Instant::now() + Duration::from_secs(30 * 60));
                    self.timer_total = 30.0 * 60.0;
                    self.timer_task = Some(title);
                    self.timer_clock = None;
                    self.last_timer_sec = -1;
                    self.note_focused = false;
                    if self.tab_visible(Tab::Timer) {
                        self.tab = Tab::Timer;
                    }
                    self.toast("Напомню через 30 минут", 2.4);
                    self.dirty = true;
                } else {
                    self.toast("Сначала напишите заметку", 2.0);
                }
            }
            Some(Hit::NoteDelete) => {
                if let Some(note) = self.notes.get(self.note_sel).cloned() {
                    system::delete_note(note.id);
                    self.notes.remove(self.note_sel);
                    if self.notes.is_empty() {
                        let id = system::new_note_id();
                        self.notes.push(system::Note {
                            id,
                            text: String::new(),
                        });
                        self.note_sel = 0;
                    } else if self.note_sel >= self.notes.len() {
                        self.note_sel = self.notes.len() - 1;
                    }
                    self.note_focused = false;
                    self.note_edit = Sel::default();
                    if self.text_drag == Some(EditTarget::Note) {
                        self.text_drag = None;
                    }
                    self.note_scroll = 0.0;
                    self.note_follow = true;
                    self.toast("Заметка удалена", 2.0);
                    self.dirty = true;
                }
            }
            Some(Hit::ToggleAutostart) => {
                self.settings.autostart = !self.settings.autostart;
                system::set_autostart(self.settings.autostart);
                system::save_settings(&self.settings);
                self.dirty = true;
            }
            Some(Hit::ToggleHideGames) => {
                self.settings.hide_in_games = !self.settings.hide_in_games;
                self.save();
                self.dirty = true;
            }
            Some(Hit::SetAppsHide(v)) => {
                self.settings.hide_for_apps = v;
                self.save();
                self.dirty = true;
            }
            Some(Hit::RemoveApp(i)) => {
                if i < self.settings.excluded_apps.len() {
                    self.settings.excluded_apps.remove(i);
                    self.save();
                    self.dirty = true;
                }
            }
            Some(Hit::OpenAppPicker) => {
                self.picker = Some(system::open_window_apps());
                self.picker_scroll = 0.0;
                self.picker_max_scroll = 0.0;
                self.dirty = true;
            }
            Some(Hit::AddBrowsers) => {
                for b in system::BROWSER_PROCESSES {
                    if !self
                        .settings
                        .excluded_apps
                        .iter()
                        .any(|p| p.eq_ignore_ascii_case(b))
                    {
                        self.settings.excluded_apps.push((*b).to_string());
                    }
                }
                self.settings.excluded_apps.sort();
                self.save();
                self.dirty = true;
            }
            Some(Hit::PickerPick(i)) => {
                if let Some(list) = &self.picker {
                    if let Some(name) = list.get(i).cloned() {
                        if let Some(pos) = self
                            .settings
                            .excluded_apps
                            .iter()
                            .position(|p| p.eq_ignore_ascii_case(&name))
                        {
                            self.settings.excluded_apps.remove(pos);
                        } else {
                            self.settings.excluded_apps.push(name);
                            self.settings.excluded_apps.sort();
                        }
                        self.save();
                        self.dirty = true;
                    }
                }
            }
            Some(Hit::PickerDone) => {
                self.picker = None;
                self.picker_scroll = 0.0;
                self.dirty = true;
            }
            Some(Hit::SetShape(s)) => {
                self.settings.shape = s;
                self.save();
                self.dirty = true;
            }
            Some(Hit::SetSkin(s)) => {
                self.settings.skin = s;
                if s == IslandSkin::Liquid {
                    self.liquid = Liquid::default();
                    self.liquid.energy = 0.9;
                    self.liquid.squash = 0.03;
                    self.liquid.phase = 0.5;
                }
                self.save();
                self.dirty = true;
            }
            Some(Hit::SetTheme(t)) => {
                self.settings.theme = t;
                if t == IslandTheme::Auto {
                    self.system_light = system::system_uses_light_theme();
                }
                self.save();
                self.dirty = true;
            }
            Some(Hit::SetColor(c)) => {
                self.settings.island_color = if c.is_some() && self.settings.island_color == c {
                    None
                } else {
                    c
                };
                self.save();
                self.dirty = true;
            }
            Some(Hit::SetAccent(c)) => {
                self.settings.accent_color = c & 0xFFFFFF;
                self.save();
                self.dirty = true;
            }
            Some(Hit::AccentHue) => {
                self.set_accent_from_x(x);
                self.save();
            }
            Some(Hit::IslandOpacity) => {
                self.set_delay_from_x(Hit::IslandOpacity, x);
                self.dirty = true;
            }
            Some(Hit::ToggleClock) => {
                self.settings.clock_in_island = !self.settings.clock_in_island;
                self.save();
                self.dirty = true;
            }
            Some(Hit::ToggleClockSeconds) => {
                self.settings.clock_seconds = !self.settings.clock_seconds;
                self.save();
                self.dirty = true;
            }
            Some(Hit::SetTimeFormat(f)) => {
                self.settings.time_format = f;
                self.save();
                self.dirty = true;
            }
            Some(Hit::ToggleBattery) => {
                self.settings.battery_in_island = !self.settings.battery_in_island;
                self.save();
                self.dirty = true;
            }
            Some(Hit::ToggleIdleDots) => {
                self.settings.hide_idle_dots = !self.settings.hide_idle_dots;
                self.save();
                self.dirty = true;
            }
            Some(Hit::ToggleNewYearSnow) => {
                self.settings.new_year_snow = !self.settings.new_year_snow;
                self.save();
                self.dirty = true;
            }
            Some(Hit::ToggleNewYearGarland) => {
                self.settings.new_year_garland = !self.settings.new_year_garland;
                self.dirty = true;
                self.save();
            }
            Some(Hit::ToggleTab(t)) => {
                self.toggle_tab(t);
                self.save();
                self.dirty = true;
            }
            Some(Hit::ToggleDock) => {
                self.settings.dock_enabled = !self.settings.dock_enabled;
                self.save();
                self.dirty = true;
            }
            Some(Hit::DockAdd) => {
                // The shell picker is modal and pumps our own messages, so keep
                // the island open while it is up instead of auto-collapsing.
                self.dialog_open = true;
                let picked = system::pick_shortcuts(self.hwnd);
                self.dialog_open = false;
                self.leave_at = None;
                if let Some(paths) = picked {
                    for path in paths {
                        if self.settings.dock.len() >= 9 {
                            break;
                        }
                        if !self
                            .settings
                            .dock
                            .iter()
                            .any(|p| p.eq_ignore_ascii_case(&path))
                        {
                            self.settings.dock.push(path);
                        }
                    }
                    self.save();
                    self.dirty = true;
                }
                // Release input focus so the island does not stay "hot" after
                // the modal file picker returns.
                self.press = None;
            }
            Some(Hit::DockRemove(i)) => {
                if i < self.settings.dock.len() {
                    self.settings.dock.remove(i);
                    self.save();
                    self.dirty = true;
                }
            }
            Some(Hit::DockOpen(i)) => {
                if let Some(path) = self.settings.dock.get(i).cloned() {
                    if std::path::Path::new(&path).exists() {
                        // ShellExecuteW runs from the main loop, not from here.
                        self.pending_open = Some(path);
                        self.set_expanded(false);
                    } else {
                        self.toast("Ярлык не найден", 2.0);
                    }
                }
            }
            Some(h @ (Hit::OpenDelay | Hit::CloseDelay | Hit::EqGain)) => {
                self.set_delay_from_x(h, x);
                self.save();
            }
            Some(Hit::UiScale) => {
                self.set_ui_scale_from_x(x);
                self.commit_ui_scale();
            }
            Some(Hit::IslandWidth) => {
                self.set_island_width_from_x(x);
                self.commit_island_width();
            }
            Some(Hit::Quit) => {
                self.quit = true;
            }
            Some(Hit::Close) => {
                self.set_expanded(false);
            }
            Some(Hit::ChatResize | Hit::ChatScroll | Hit::ChatHistoryScroll) => {}
            Some(Hit::Scrollbar(_)) => {}
            Some(Hit::MixerToggle) => self.toggle_mixer(),
            Some(Hit::MixerSlider(_)) => {}
            Some(Hit::MixerHover(_)) => {}
            None => {}
        }
    }

    pub fn on_clipboard_text(&mut self, text: Option<String>) {
        let Some(text) = text else { return };
        if text.is_empty() {
            return;
        }
        if self.clip_history.first().map(|(t, _)| *t == text).unwrap_or(false) {
            self.clipboard_text = text;
            return;
        }
        let now = SystemTime::now();
        self.clip_history.retain(|(t, _)| *t != text);
        self.clip_history.insert(0, (text.clone(), now));
        // Keep a generous session log; rows are drawn lazily so this stays fast.
        if self.clip_history.len() > 1000 {
            self.clip_history.truncate(1000);
        }
        self.clip_scroll = 0.0;
        self.clip_scroll_target = 0.0;
        self.clipboard_text = text;
        self.clipboard_time = Some(Instant::now());
        self.persist_clipboard();
        self.dirty = true;
        self.toast_ok("Скопировано", 2.0);
    }

    /// Marker used inside the shared clipboard history for saved screenshots.
    pub fn clip_image_marker(path: &str) -> String {
        format!("{}{}", CLIP_IMAGE_PREFIX, path)
    }

    pub fn clip_image_path(entry: &str) -> Option<&str> {
        entry.strip_prefix(CLIP_IMAGE_PREFIX)
    }

    /// Log a screenshot copied with PrtScr or Win+Shift+S. The bitmap is stored
    /// once on disk, while the history keeps a tiny marker that survives
    /// restarts together with the text entries.
    pub fn on_clipboard_image(&mut self, image: Option<(String, u32, u32)>) {
        if self.clip_ignore_image {
            self.clip_ignore_image = false;
            return;
        }
        let Some((path, w, h)) = image else { return };
        let marker = Self::clip_image_marker(&path);
        if self.clip_history.first().map(|(t, _)| *t == marker).unwrap_or(false) {
            return;
        }
        let now = SystemTime::now();
        // The screenshot folder is pruned to a fixed count; forget rows whose
        // bitmap is gone so they cannot be clicked into an empty paste.
        self.clip_history.retain(|(t, _)| match Self::clip_image_path(t) {
            Some(p) => std::path::Path::new(p).exists(),
            None => true,
        });
        self.clip_history.retain(|(t, _)| *t != marker);
        self.clip_history.insert(0, (marker, now));
        if self.clip_history.len() > 500 {
            self.clip_history.truncate(500);
        }
        self.clip_scroll = 0.0;
        self.clip_scroll_target = 0.0;
        self.clipboard_time = Some(Instant::now());
        self.persist_clipboard();
        self.dirty = true;
        self.toast_ok2(
            "Скопировано",
            &format!("Скриншот {}×{}", w, h),
            2.4,
        );
    }

    /// Write the current list to `%APPDATA%\MellowBar\clipboard.json`.
    fn persist_clipboard(&self) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let items: Vec<(String, u64)> = self
            .clip_history
            .iter()
            .take(500)
            .map(|(text, at)| {
                let age = at.elapsed().map(|d| d.as_secs()).unwrap_or(0);
                (text.clone(), now.saturating_sub(age))
            })
            .collect();
        system::save_clipboard_history(&items);
    }

    /// Fill the history with the item that is already on the clipboard at
    /// startup, without showing a notification for it.
    pub fn seed_clipboard(&mut self, text: Option<String>) {
        let Some(text) = text else { return };
        if text.is_empty() {
            return;
        }
        self.clip_history.retain(|(t, _)| *t != text);
        self.clip_history.insert(0, (text.clone(), SystemTime::now()));
        self.clip_history.truncate(500);
        self.clipboard_text = text;
        self.clipboard_time = Some(Instant::now());
        self.persist_clipboard();
    }

    pub fn on_drop(&mut self, paths: Vec<String>) {
        if paths.is_empty() {
            return;
        }
        let n = paths.len();
        for p in paths {
            if !self.files.contains(&p) {
                self.files.push(p);
            }
        }
        if self.files.len() > 30 {
            self.files.drain(0..self.files.len() - 30);
        }
        self.file_page = 0;
        if self.tab_visible(Tab::Files) {
            self.tab = Tab::Files;
        }
        self.set_expanded(true);
        self.toast(&format!("Добавлено файлов: {}", n), 2.0);
    }

    pub fn media_pos(&self) -> f64 {
        let s = &self.snap;
        let mut pos = s.pos;
        if s.playing {
            if let Some(at) = s.at {
                pos += at.elapsed().as_secs_f64();
            }
        }
        if s.len > 0.0 {
            pos.clamp(0.0, s.len)
        } else {
            pos
        }
    }

    /// Eased 0..1 value of a settings switch. The first time a switch is seen
    /// it starts at its target, so opening the page never animates everything
    /// from off. Later changes glide over ~0.16 s.
    pub fn toggle_anim(&mut self, hit: Hit, on: bool) -> f32 {
        let target = if on { 1.0 } else { 0.0 };
        let Some(i) = self.toggle_anims.iter().position(|(h, _)| *h == hit) else {
            self.toggle_anims.push((hit, target));
            return target;
        };
        let dt = self.anim_dt;
        let mut value = self.toggle_anims[i].1;
        if dt <= 0.0 || (value - target).abs() < 0.001 {
            value = target;
        } else {
            let k = 1.0 - (-dt / 0.055).exp();
            value += (target - value) * k;
            if (value - target).abs() < 0.006 {
                value = target;
            }
            self.dirty = true;
        }
        self.toggle_anims[i].1 = value;
        value
    }

    pub fn toggle_pressed(&mut self, h: Hit) {
        self.press = Some(h);
        self.dirty = true;
    }

    pub fn release(&mut self, x: f32, y: f32) {
        self.liquid_release();
        self.file_drag = None;
        let hit = self.hit_at(x, y);
        let pressed = self.press.take();
        self.dirty = true;
        let text_field = matches!(
            pressed,
            Some(Hit::NoteEditor)
                | Some(Hit::TimerInput)
                | Some(Hit::ChatInput)
                | Some(Hit::AiField(_))
                | Some(Hit::WeatherInput)
        );
        let drag_hit = matches!(
            pressed,
            Some(Hit::ChatResize)
                | Some(Hit::ChatScroll)
                | Some(Hit::ChatHistoryScroll)
                | Some(Hit::Scrollbar(_))
                | Some(Hit::ChatText(_))
                | Some(Hit::MixerSlider(_))
        );
        if let Some(Hit::MixerSlider(target)) = pressed {
            // Send one final value in case the last move was throttled.
            self.set_mixer_volume(target, y, true);
        }
        if let Some(Hit::Brightness(i)) = pressed {
            self.set_brightness(i, x, true);
        }
        if pressed == Some(Hit::UiScale) {
            self.commit_ui_scale();
        }
        if pressed == Some(Hit::IslandWidth) {
            self.commit_island_width();
        }
        if pressed == Some(Hit::ChatResize) {
            // Remember the new chat height across restarts.
            self.chat_resize_from = None;
            self.settings.chat_panel_h =
                self.chat_panel_h.round().clamp(CHAT_PANEL_MIN_H, CHAT_PANEL_MAX_H) as u32;
            self.save();
        }
        self.chat_scroll_drag = false;
        self.chat_hist_drag = false;
        self.scroll_drag = None;
        self.chat_selecting = false;
        if pressed.is_some() && pressed == hit && !text_field && !drag_hit {
            self.click(x, y);
        } else if pressed.is_none() && self.timer_input_focused {
            // A click on an empty part of the page should drop the field too.
            self.unfocus_timer_input();
        } else if pressed.is_none() && self.weather_focused {
            self.unfocus_weather();
        }
        self.text_drag = None;
        if matches!(
            pressed,
            Some(Hit::OpenDelay)
                | Some(Hit::CloseDelay)
                | Some(Hit::EqGain)
                | Some(Hit::IslandOpacity)
                | Some(Hit::AccentHue)
        ) {
            // Save once at the end of a drag instead of on every pixel.
            self.save();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        backspace_sel, char_len, delete_range, fader_value, parse_clock_task, prev_char,
        replace_range, spring, Liquid, Sel, Tab,
    };

    /// While the button is held the dent must stay deep instead of easing back
    /// to zero right after the press.
    #[test]
    fn held_press_keeps_the_dent() {
        let mut l = Liquid::default();
        l.held = true;
        l.poke = 0.58;
        l.poke_v = 3.2;
        for _ in 0..90 {
            spring(&mut l.poke, &mut l.poke_v, 0.86, 300.0, 18.0, 0.016);
        }
        assert!(l.poke > 0.82, "held dent settled at {}", l.poke);
    }

    /// Releasing throws the dent outward past the rest shape, which is what
    /// makes press and release feel like two different events.
    #[test]
    fn release_rebounds_outward() {
        let mut l = Liquid::default();
        l.held = true;
        l.poke = 0.86;
        for _ in 0..40 {
            spring(&mut l.poke, &mut l.poke_v, 0.86, 300.0, 18.0, 0.016);
        }
        l.held = false;
        l.poke_v = l.poke_v.min(-7.5);
        let mut lowest = 1.0f32;
        for _ in 0..120 {
            spring(&mut l.poke, &mut l.poke_v, 0.0, 300.0, 18.0, 0.016);
            lowest = lowest.min(l.poke);
        }
        assert!(lowest < -0.03, "rebound only reached {lowest}");
        // and it settles back to the rest shape
        assert!(l.poke.abs() < 0.01, "did not settle: {}", l.poke);
    }

    #[test]
    fn vertical_fader_maps_ends_and_middle() {
        assert_eq!(fader_value(100.0, 200.0, 100.0), 1.0);
        assert_eq!(fader_value(100.0, 200.0, 200.0), 0.5);
        assert_eq!(fader_value(100.0, 200.0, 300.0), 0.0);
        assert_eq!(fader_value(100.0, 200.0, 50.0), 1.0);
        assert_eq!(fader_value(100.0, 200.0, 400.0), 0.0);
        // A collapsing mixer can hand over a tiny rect; it must not divide by 0.
        assert_eq!(fader_value(10.0, 0.0, 9.0), 1.0);
    }

    #[test]
    fn tab_mask_hides_only_requested_pages() {
        assert!(!Tab::Music.is_hidden(0));
        // The gear must survive even a fully set mask.
        assert!(!Tab::Settings.is_hidden(0x1FF));
        let mask = 1 << Tab::Weather.index();
        assert!(Tab::Weather.is_hidden(mask));
        assert!(!Tab::Files.is_hidden(mask));
        assert!(!Tab::Discord.is_hidden(mask));
    }

    #[test]
    fn parses_clock_and_task() {
        assert_eq!(
            parse_clock_task("23:00 Постирать вещи"),
            Some((23, 0, "Постирать вещи".to_string()))
        );
        assert_eq!(
            parse_clock_task("15:43 пойти в магазин"),
            Some((15, 43, "пойти в магазин".to_string()))
        );
        assert_eq!(
            parse_clock_task(" 9:05 чай "),
            Some((9, 5, "чай".to_string()))
        );
        assert_eq!(parse_clock_task("23:00"), Some((23, 0, String::new())));
        assert_eq!(parse_clock_task("23:00 "), Some((23, 0, String::new())));
    }

    #[test]
    fn rejects_bad_clock() {
        for s in [
            "", "23", "23:", "23:0", "24:00", "23:60", "23.00", "2300", "23:00x", "ab:cd",
            ":00", "23:00:00",
        ] {
            assert!(parse_clock_task(s).is_none(), "{s:?} should be rejected");
        }
    }

    #[test]
    fn selection_edits_use_char_indices() {
        let mut text = "Привет мир".to_string();
        let caret = replace_range(
            &mut text,
            Sel {
                caret: 6,
                anchor: 0,
            },
            "Hello",
        );
        assert_eq!(text, "Hello мир");
        assert_eq!(caret, 5);
        assert_eq!(char_len(&text), 9);

        // Delete a Cyrillic range without touching the surrounding bytes.
        let (at, removed) = delete_range(
            &mut text,
            Sel {
                caret: 9,
                anchor: 6,
            },
        );
        assert_eq!(text, "Hello ");
        assert_eq!(at, 6);
        assert_eq!(removed, "мир");
    }

    #[test]
    fn selection_and_backspace_handle_surrogate_pairs() {
        let mut text = "a😀b".to_string();
        // One char selection around the emoji must remove both UTF-16 units.
        let (at, removed) = delete_range(
            &mut text,
            Sel {
                caret: 2,
                anchor: 1,
            },
        );
        assert_eq!(removed, "😀");
        assert_eq!(text, "ab");
        assert_eq!(at, 1);

        // Backspace from index 1 removes exactly the 'a', not two chars.
        let prev = prev_char(&text, 1);
        assert_eq!(prev, 0);
        assert_eq!(&text[prev..], "ab");
    }

    #[test]
    fn backspace_removes_one_cyrillic_char_at_end() {
        // Regression: the previous index used to be a byte offset, so at the
        // end of a Russian string both boundaries clamped to the same byte and
        // backspace deleted nothing.
        let mut text = "Привет".to_string();
        let caret = char_len(&text);
        let sel = backspace_sel(&mut text, Sel::at(caret));
        assert_eq!(sel.caret, caret - 1);
        assert_eq!(text, "Приве");

        // A non-empty selection is removed wholesale.
        let mut text = "Привет мир".to_string();
        let sel = backspace_sel(
            &mut text,
            Sel {
                caret: 10,
                anchor: 6,
            },
        );
        assert_eq!(text, "Привет");
        assert_eq!(sel.caret, 6);
    }
}
