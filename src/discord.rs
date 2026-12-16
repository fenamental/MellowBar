//! Discord voice state over the local RPC pipe.
//!
//! Discord only reveals the current voice channel, its participants and our own
//! mute state to an application the user has explicitly authorised. There is no
//! way around that, so the tab walks the user through creating a Discord
//! application and then authorises through `AUTHORIZE` with PKCE. The access
//! token is kept in `settings.ini` so the next launch authenticates silently.
//!
//! Discord requires every application to have at least one OAuth2 redirect URI
//! registered, even for the in-client RPC consent dialog. We recommend
//! `http://localhost`; it is never actually opened.

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::io::AsRawHandle;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::core::PCWSTR;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
use windows::Win32::System::Pipes::PeekNamedPipe;

/// Redirect URI the user must add in the Discord developer portal. Discord
/// refuses to open the consent dialog when an application has none.
pub const REDIRECT_URI: &str = "http://localhost";
pub const PORTAL_URL: &str = "https://discord.com/developers/applications";
pub fn oauth_url(client_id: &str) -> String {
    format!("https://discord.com/developers/applications/{client_id}/oauth2")
}

/// Scopes the base connection needs.
const BASE_SCOPES: [&str; 5] = [
    "rpc",
    "identify",
    "guilds",
    "rpc.voice.read",
    "rpc.voice.write",
];

/// Optional scopes for camera and screen share. Discord may refuse them; the
/// connection then falls back to `BASE_SCOPES` and only those two buttons stay
/// unavailable. Both `TOGGLE_VIDEO` and `TOGGLE_SCREENSHARE` are real Discord
/// RPC commands (undocumented on the public docs, documented by userdoccers).
const SCOPES: [&str; 9] = [
    "rpc",
    "identify",
    "guilds",
    "rpc.voice.read",
    "rpc.voice.write",
    "rpc.video.read",
    "rpc.video.write",
    "rpc.screenshare.read",
    "rpc.screenshare.write",
];

const SCOPE_VIDEO: &str = "rpc.video.write";
const SCOPE_SCREENSHARE: &str = "rpc.screenshare.write";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// No application id yet: show the setup instructions.
    Setup,
    Connecting,
    /// The application is configured but there is no valid token.
    NeedAuth,
    Connected,
    Offline,
    Error,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct User {
    pub name: String,
    /// Discord @handle without the leading `@`; may equal `name`.
    pub username: String,
    pub muted: bool,
    pub speaking: bool,
    /// Deterministic avatar tint chosen from the (stable) display name.
    pub color: u32,
    pub is_self: bool,
    /// Discord CDN URL of the member's avatar; empty when unknown.
    pub avatar: String,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Snapshot {
    pub mode: Mode,
    pub detail: String,
    pub guild: String,
    /// CDN URL of the guild icon; empty when the server has no icon yet.
    pub guild_icon: String,
    pub channel: String,
    pub guild_id: String,
    pub channel_id: String,
    pub users: Vec<User>,
    pub mic_muted: bool,
    pub deafened: bool,
    pub joined: bool,
    pub live: bool,
    /// Last joined channel id, so "Войти" can rejoin without Discord.
    pub last_channel: String,
    /// Display name returned by AUTHENTICATE, empty until connected.
    pub account: String,
    /// Discord @handle of the signed-in account, without the leading `@`.
    pub account_username: String,
    /// Avatar of the signed-in account, shown in the hero card.
    pub self_avatar: String,
    /// Whether the stored token carries the optional camera / screen-share
    /// scopes. Only then can the two buttons talk to Discord.
    pub can_video: bool,
    pub can_screenshare: bool,
    /// Live state reported by VIDEO_STATE_UPDATE / SCREENSHARE_STATE_UPDATE.
    pub camera_on: bool,
    pub screen_on: bool,
    /// One-line hint shown above the participant list (authorization prompts,
    /// "join a voice channel first", ...).
    pub notice: String,
}

impl Snapshot {
    pub fn empty(mode: Mode, detail: &str) -> Self {
        Self {
            mode,
            detail: detail.to_string(),
            guild: String::new(),
            guild_icon: String::new(),
            channel: String::new(),
            guild_id: String::new(),
            channel_id: String::new(),
            users: Vec::new(),
            mic_muted: false,
            deafened: false,
            joined: false,
            live: true,
            last_channel: String::new(),
            account: String::new(),
            account_username: String::new(),
            self_avatar: String::new(),
            can_video: false,
            can_screenshare: false,
            camera_on: false,
            screen_on: false,
            notice: String::new(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Token {
    pub access: String,
    pub refresh: String,
    /// Unix seconds; 0 means "unknown".
    pub expires_at: u64,
}

pub enum AuthEvent {
    Token(Token),
    /// Discord rejected the token (or it expired and could not be refreshed).
    Revoked,
}

pub enum Cmd {
    /// Save the id and open the Discord consent dialog on the next pipe.
    Connect(String),
    Mic,
    Deafen,
    /// Forget the token and ask for consent again on the next connect.
    SignOut,
    /// true = join the last channel again, false = leave the call.
    Voice(bool),
    /// Turn the camera on/off (`TOGGLE_VIDEO`).
    Video,
    /// Start/stop screen sharing (`TOGGLE_SCREENSHARE`). Without a process id
    /// Discord opens its own window/screen picker.
    Screen,
}

pub struct Handle {
    shared: Arc<Mutex<Snapshot>>,
    tx: Sender<Cmd>,
    auth_rx: Receiver<AuthEvent>,
}

impl Handle {
    pub fn new(client_id: String, token: String, refresh: String, expires_at: u64) -> Self {
        let (tx, rx) = mpsc::channel();
        let (auth_tx, auth_rx) = mpsc::channel();
        let shared = Arc::new(Mutex::new(Snapshot::empty(Mode::Setup, "")));
        let worker_shared = shared.clone();
        let token = Token {
            access: token,
            refresh,
            expires_at,
        };
        thread::spawn(move || worker(worker_shared, auth_tx, rx, client_id, token));
        Self {
            shared,
            tx,
            auth_rx,
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        self.shared
            .lock()
            .map(|s| s.clone())
            .unwrap_or_else(|_| Snapshot::empty(Mode::Setup, ""))
    }

    /// Token updates produced by the worker (new authorisation or rejection).
    pub fn poll_auth(&self) -> Option<AuthEvent> {
        self.auth_rx.try_recv().ok()
    }

    pub fn connect(&self, id: String) {
        let _ = self.tx.send(Cmd::Connect(id));
    }

    pub fn toggle_mic(&self) {
        let _ = self.tx.send(Cmd::Mic);
    }

    pub fn toggle_deafen(&self) {
        let _ = self.tx.send(Cmd::Deafen);
    }

    pub fn sign_out(&self) {
        let _ = self.tx.send(Cmd::SignOut);
    }

    pub fn set_voice(&self, joined: bool) {
        let _ = self.tx.send(Cmd::Voice(joined));
    }

    pub fn toggle_video(&self) {
        let _ = self.tx.send(Cmd::Video);
    }

    pub fn toggle_screen(&self) {
        let _ = self.tx.send(Cmd::Screen);
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn avatar_color(name: &str) -> u32 {
    const PALETTE: [u32; 8] = [
        0x5865F2, 0xEB459E, 0x57F287, 0xFEE75C, 0x00A8FC, 0xF47FFF, 0xFAA61A, 0xED4245,
    ];
    let mut h = 0u32;
    for b in name.bytes() {
        h = h.wrapping_mul(31).wrapping_add(b as u32);
    }
    PALETTE[(h as usize) % PALETTE.len()]
}

/// Discord CDN avatar for a user id + avatar hash. Users without a custom
/// avatar get one of Discord's generated default avatars.
fn avatar_url(id: &str, hash: &str) -> String {
    if !hash.is_empty() {
        format!("https://cdn.discordapp.com/avatars/{id}/{hash}.png?size=128")
    } else {
        let index = id
            .parse::<u64>()
            .map(|n| (n >> 22) % 6)
            .unwrap_or(0);
        format!("https://cdn.discordapp.com/embed/avatars/{index}.png")
    }
}

/// Guild icons arrive either as a ready CDN URL (`icon_url`) or as a bare
/// image hash depending on the Discord build. Support both.
fn guild_icon_url(id: &str, guild: &Value) -> String {
    if let Some(url) = guild.get("icon_url").and_then(Value::as_str) {
        if !url.is_empty() {
            return url.to_string();
        }
    }
    if let Some(hash) = guild.get("icon").and_then(Value::as_str) {
        if !hash.is_empty() {
            let ext = if hash.starts_with("a_") { "gif" } else { "png" };
            return format!("https://cdn.discordapp.com/icons/{id}/{hash}.{ext}?size=128");
        }
    }
    String::new()
}

fn patch(shared: &Arc<Mutex<Snapshot>>, f: impl FnOnce(&mut Snapshot)) {
    if let Ok(mut s) = shared.lock() {
        f(&mut s);
    }
}

/// Diagnose the Discord flow without leaking tokens. The log is recreated on
/// every worker start, so it only ever holds the latest session.
fn dlog_path() -> std::path::PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_default();
    std::path::PathBuf::from(base)
        .join("WinIsland")
        .join("discord.log")
}

fn dlog(msg: &str) {
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dlog_path())
    {
        let _ = writeln!(f, "{} {msg}", now_secs());
    }
}

fn dlog_reset() {
    let _ = std::fs::write(dlog_path(), b"");
}

/// Publish a status card, without clobbering a live channel for the same mode.
fn status(shared: &Arc<Mutex<Snapshot>>, mode: Mode, detail: &str) {
    let mut changed = false;
    if let Ok(mut s) = shared.lock() {
        if s.mode == mode && s.detail == detail {
            return;
        }
        let account = std::mem::take(&mut s.account);
        let account_username = std::mem::take(&mut s.account_username);
        let self_avatar = std::mem::take(&mut s.self_avatar);
        let last_channel = std::mem::take(&mut s.last_channel);
        *s = Snapshot::empty(mode, detail);
        s.account = account;
        s.account_username = account_username;
        s.self_avatar = self_avatar;
        s.last_channel = last_channel;
        s.mic_muted = false;
        s.deafened = false;
        changed = true;
    }
    if changed {
        dlog(&format!("status {mode:?}: {detail}"));
    }
}

/// Publish a connection failure. A rejected application id is a configuration
/// error, not a closed Discord client, so it gets its own card and detail.
fn status_connect_error(shared: &Arc<Mutex<Snapshot>>, error: &str) {
    if error.to_lowercase().contains("invalid client id") {
        status(
            shared,
            Mode::Error,
            "Неверный Application ID — проверь ID приложения",
        );
    } else if error.is_empty() {
        status(shared, Mode::Offline, "Discord закрыт или перезапущен");
    } else {
        status(shared, Mode::Offline, error);
    }
}

fn initial(shared: &Arc<Mutex<Snapshot>>, client_id: &str, token: &Token) {
    if client_id.trim().is_empty() {
        status(shared, Mode::Setup, "нужен Application ID");
    } else if token.access.is_empty() {
        status(shared, Mode::NeedAuth, "нажми «Подключить»");
    } else {
        status(shared, Mode::Connecting, "подключаемся к Discord…");
    }
}

fn worker(
    shared: Arc<Mutex<Snapshot>>,
    auth_tx: Sender<AuthEvent>,
    rx: Receiver<Cmd>,
    client_id: String,
    mut token: Token,
) {
    let mut cur_id = client_id.trim().to_string();
    let mut conn: Option<Conn> = None;
    let mut retry_at = Instant::now();
    let mut last_error = String::new();
    let mut refresh_tried = false;
    // True only after the user pressed "Подключить": a missing token then means
    // "open the consent dialog" instead of "wait for the user".
    let mut want_auth = false;
    // True after "Отключить": keep the token, but do not reconnect until the
    // user presses "Подключить" again.
    let mut detached = false;
    // Open a fresh pipe and run AUTHORIZE (instead of AUTHENTICATE) because
    // the user pressed camera/screen share and the token lacks the scopes.
    let mut force_auth = false;
    // Button to run once the extra permissions arrive.
    let mut upgrade: Option<PendingAction> = None;

    dlog_reset();
    dlog(&format!(
        "worker start id={cur_id} token={} refresh={} expires={}",
        !token.access.is_empty(),
        !token.refresh.is_empty(),
        token.expires_at
    ));

    initial(&shared, &cur_id, &token);

    loop {
        // ---- commands -------------------------------------------------
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                Cmd::Connect(id) => {
                    let id = id.trim().to_string();
                    dlog(&format!("connect requested id={id}"));
                    if id != cur_id {
                        token = Token::default();
                        let _ = auth_tx.send(AuthEvent::Revoked);
                    }
                    cur_id = id;
                    conn = None;
                    retry_at = Instant::now();
                    refresh_tried = false;
                    force_auth = false;
                    upgrade = None;
                    detached = false;
                    want_auth = !cur_id.is_empty();
                    if cur_id.is_empty() {
                        status(&shared, Mode::Setup, "нужен Application ID");
                    } else if token.access.is_empty() {
                        status(&shared, Mode::Connecting, "открываем окно Discord…");
                    } else {
                        status(&shared, Mode::Connecting, "подключаемся к Discord…");
                    }
                }
                Cmd::Mic => {
                    if let Some(c) = conn.as_mut() {
                        if c.phase == Phase::Ready {
                            let muted = !c.mic;
                            c.set_mute(muted);
                            c.mic = muted;
                            patch(&shared, |s| s.mic_muted = muted);
                        }
                    }
                }
                Cmd::Deafen => {
                    if let Some(c) = conn.as_mut() {
                        if c.phase == Phase::Ready {
                            let deaf = !c.deaf;
                            c.set_deaf(deaf);
                            c.deaf = deaf;
                            patch(&shared, |s| s.deafened = deaf);
                        }
                    }
                }
                Cmd::SignOut => {
                    // "Отключить" only closes the pipe. The OAuth token is kept
                    // so the next "Подключить" reconnects instantly without a
                    // consent popup; only a real revoke should drop it.
                    conn = None;
                    retry_at = Instant::now();
                    refresh_tried = false;
                    want_auth = false;
                    force_auth = false;
                    upgrade = None;
                    detached = true;
                    status(&shared, Mode::NeedAuth, "отключено — нажми «Подключить»");
                }
                Cmd::Voice(join) => {
                    if let Some(c) = conn.as_mut() {
                        if c.phase == Phase::Ready {
                            if join {
                                let id = c.last_channel.clone();
                                if !id.is_empty() {
                                    c.select(Some(id));
                                }
                            } else {
                                if !c.channel_id.is_empty() {
                                    c.last_channel = c.channel_id.clone();
                                }
                                c.select(None);
                            }
                        }
                    }
                }
                Cmd::Video => {
                    let ready = conn
                        .as_ref()
                        .map(|c| c.phase == Phase::Ready)
                        .unwrap_or(false);
                    if ready {
                        if conn.as_ref().map(|c| c.has_scope(SCOPE_VIDEO)).unwrap_or(false) {
                            if let Some(c) = conn.as_mut() {
                                c.press_video(&shared);
                            }
                        } else {
                            upgrade = Some(PendingAction::Video);
                            force_auth = true;
                            want_auth = true;
                            conn = None;
                            retry_at = Instant::now();
                            patch(&shared, |s| {
                                s.notice = "подтверди доступ в окне Discord…".to_string()
                            });
                        }
                    }
                }
                Cmd::Screen => {
                    let ready = conn
                        .as_ref()
                        .map(|c| c.phase == Phase::Ready)
                        .unwrap_or(false);
                    if ready {
                        if conn
                            .as_ref()
                            .map(|c| c.has_scope(SCOPE_SCREENSHARE))
                            .unwrap_or(false)
                        {
                            if let Some(c) = conn.as_mut() {
                                c.press_screen(&shared);
                            }
                        } else {
                            upgrade = Some(PendingAction::Screen);
                            force_auth = true;
                            want_auth = true;
                            conn = None;
                            retry_at = Instant::now();
                            patch(&shared, |s| {
                                s.notice = "подтверди доступ в окне Discord…".to_string()
                            });
                        }
                    }
                }
            }
        }

        if detached {
            status(&shared, Mode::NeedAuth, "отключено — нажми «Подключить»");
            thread::sleep(Duration::from_millis(30));
            continue;
        }

        if cur_id.is_empty() {
            status(&shared, Mode::Setup, "нужен Application ID");
            thread::sleep(Duration::from_millis(30));
            continue;
        }

        let awaiting = conn
            .as_ref()
            .map(|c| matches!(c.phase, Phase::Authorizing | Phase::Authenticating))
            .unwrap_or(false);
        if token.access.is_empty() && !want_auth && !awaiting {
            status(&shared, Mode::NeedAuth, "нажми «Подключить»");
            thread::sleep(Duration::from_millis(30));
            continue;
        }

        // Refresh an expired access token once before giving up on it.
        if token.expires_at != 0 && now_secs() + 60 >= token.expires_at {
            if !refresh_tried {
                refresh_tried = true;
                status(&shared, Mode::Connecting, "обновляем сессию Discord…");
                match refresh_token(&cur_id, &token.refresh) {
                    Ok(fresh) => {
                        dlog("refresh ok");
                        token = fresh.clone();
                        let _ = auth_tx.send(AuthEvent::Token(fresh));
                        conn = None;
                        retry_at = Instant::now();
                    }
                    Err(e) => {
                        // The refresh token is unusable (expired or issued
                        // before "Public Client" was enabled). The app is still
                        // authorized in Discord itself, so ask for a fresh code
                        // without any window instead of bothering the user.
                        dlog(&format!("refresh failed: {e}; retry via silent AUTHORIZE"));
                        token = Token::default();
                        let _ = auth_tx.send(AuthEvent::Revoked);
                        want_auth = true;
                        conn = None;
                        refresh_tried = false;
                        status(&shared, Mode::Connecting, "обновляем доступ к Discord…");
                    }
                }
            }
            thread::sleep(Duration::from_millis(30));
            continue;
        }

        // ---- connection ----------------------------------------------
        if conn.is_none() {
            if Instant::now() < retry_at {
                thread::sleep(Duration::from_millis(20));
                continue;
            }
            match Conn::open(
                &cur_id,
                &token.access,
                auth_tx.clone(),
                force_auth,
                upgrade.is_some(),
                upgrade,
            ) {
                Ok(mut c) => {
                    status(&shared, Mode::Connecting, "подключаемся к Discord…");
                    let alive = c.pump(&shared, &mut last_error);
                    if alive {
                        conn = Some(c);
                    } else {
                        status_connect_error(&shared, &last_error);
                        retry_at = Instant::now() + Duration::from_secs(3);
                    }
                }
                Err(e) => {
                    last_error = e.clone();
                    status_connect_error(&shared, &e);
                    retry_at = Instant::now() + Duration::from_secs(3);
                }
            }
            continue;
        }

        let (alive, revoked, authorizing, restart, ready, fresh) = {
            let c = conn.as_mut().unwrap();
            let alive = c.pump(&shared, &mut last_error);
            (
                alive,
                c.revoked,
                matches!(c.phase, Phase::Authorizing | Phase::Authenticating),
                c.restart,
                c.phase == Phase::Ready,
                c.fresh_token.take(),
            )
        };
        if let Some(t) = fresh {
            token = t;
        }
        if ready {
            force_auth = false;
            upgrade = None;
        }
        if authorizing {
            // The consent dialog is open; do not pop another one if the pipe
            // blips. The user can press "Подключить" again.
            want_auth = false;
        }
        if restart {
            // The extra-permission connection is unauthenticated; drop it and
            // reconnect normally with the unchanged token.
            conn = None;
            force_auth = false;
            upgrade = None;
            retry_at = Instant::now();
            continue;
        }
        if !alive {
            conn = None;
            // A pipe error is not an auth failure: Discord may have been
            // restarted. Keep the token and try again in a moment.
            status_connect_error(&shared, &last_error);
            retry_at = Instant::now() + Duration::from_secs(3);
            continue;
        }
        if revoked {
            conn = None;
            token = Token::default();
            want_auth = false;
            let _ = auth_tx.send(AuthEvent::Revoked);
            status(
                &shared,
                Mode::NeedAuth,
                "Discord отклонил доступ — нажми «Подключить» снова",
            );
            continue;
        }

        if let Some(c) = conn.as_mut() {
            if c.phase == Phase::Authorizing
                && c.authorize_sent.elapsed() > Duration::from_secs(120)
            {
                if c.upgrade_auth {
                    // This pipe never authenticated; drop it and reconnect
                    // normally instead of faking a live connection.
                    c.upgrade_auth = false;
                    c.pending = None;
                    c.restart = true;
                    patch(&shared, |s| {
                        s.notice = "доступ к камере/демонстрации не подтверждён".to_string()
                    });
                } else {
                    c.phase = Phase::Idle;
                    status(
                        &shared,
                        Mode::Error,
                        "Доступ не подтверждён — нажми «Подключить» ещё раз",
                    );
                }
            }
            if c.phase == Phase::Ready {
                let now = Instant::now();
                if now >= c.next_poll {
                    c.next_poll = now + Duration::from_secs(2);
                    c.request("GET_SELECTED_VOICE_CHANNEL", json!({}));
                    c.request("GET_VOICE_SETTINGS", json!({}));
                }
            }
        }

        thread::sleep(Duration::from_millis(15));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    WaitReady,
    Authorizing,
    Authenticating,
    Ready,
    Idle,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PendingAction {
    Video,
    Screen,
}

struct VoiceUser {
    id: String,
    name: String,
    username: String,
    muted: bool,
    speaking: bool,
    is_self: bool,
    avatar: String,
}

struct Conn {
    file: File,
    phase: Phase,
    nonce: u64,
    buf: Vec<u8>,
    next_poll: Instant,
    authorize_sent: Instant,
    client_id: String,
    verifier: String,
    token: String,
    self_id: String,
    self_name: String,
    self_username: String,
    self_avatar: String,
    guilds: HashMap<String, String>,
    guild_icons: HashMap<String, String>,
    /// Servers we already asked `GET_GUILD` for, so a missing icon does not
    /// trigger a request on every voice update.
    guild_probed: HashSet<String>,
    guild_id: String,
    channel_id: String,
    channel: String,
    last_channel: String,
    subscribed: String,
    mic: bool,
    deaf: bool,
    users: Vec<VoiceUser>,
    auth_tx: Sender<AuthEvent>,
    revoked: bool,
    /// The last AUTHORIZE used `prompt=none`; a rejection means the user has to
    /// approve the consent window after all.
    silent_auth: bool,
    /// Scopes actually granted by the current token (from AUTHENTICATE).
    scopes: Vec<String>,
    /// Discord refused the optional camera/screenshare scopes; stop asking.
    extra_denied: bool,
    /// A re-authorization is running only to unlock camera / screen share, so
    /// a declined popup must not tear down the working connection.
    upgrade_auth: bool,
    /// The button pressed before the permission was granted; run it once the
    /// new token arrives.
    pending: Option<PendingAction>,
    /// Opened only to ask for the camera/screen scopes: run AUTHORIZE even
    /// when a token is present (the fresh pipe is not authenticated yet).
    force_auth: bool,
    /// Include the optional camera/screen scopes in AUTHORIZE.
    want_extras: bool,
    /// This pipe is unauthenticated and must be dropped (permission declined).
    restart: bool,
    /// Token obtained by AUTHORIZE on this pipe, for the worker to remember.
    fresh_token: Option<Token>,
    camera_on: bool,
    screen_on: bool,
    notice: String,
}

impl Conn {
    fn open(
        client_id: &str,
        token: &str,
        auth_tx: Sender<AuthEvent>,
        force_auth: bool,
        want_extras: bool,
        pending: Option<PendingAction>,
    ) -> Result<Self, String> {
        let mut file = None;
        for i in 0..10 {
            let path = format!(r"\\.\pipe\discord-ipc-{}", i);
            if let Ok(f) = std::fs::OpenOptions::new().read(true).write(true).open(&path) {
                file = Some(f);
                break;
            }
        }
        let file = file.ok_or_else(|| "Discord не запущен".to_string())?;
        dlog(&format!("pipe opened for id={client_id} token={}", !token.is_empty()));
        let mut c = Self {
            file,
            phase: Phase::WaitReady,
            nonce: 0,
            buf: Vec::new(),
            next_poll: Instant::now(),
            authorize_sent: Instant::now(),
            client_id: client_id.to_string(),
            verifier: String::new(),
            token: token.to_string(),
            self_id: String::new(),
            self_name: String::new(),
            self_username: String::new(),
            self_avatar: String::new(),
            guilds: HashMap::new(),
            guild_icons: HashMap::new(),
            guild_probed: HashSet::new(),
            guild_id: String::new(),
            channel_id: String::new(),
            channel: String::new(),
            last_channel: String::new(),
            subscribed: String::new(),
            mic: false,
            deaf: false,
            users: Vec::new(),
            auth_tx,
            revoked: false,
            silent_auth: false,
            scopes: Vec::new(),
            extra_denied: false,
            upgrade_auth: force_auth,
            pending,
            force_auth,
            want_extras,
            restart: false,
            fresh_token: None,
            camera_on: false,
            screen_on: false,
            notice: String::new(),
        };
        c.send(0, &json!({ "v": 1, "client_id": client_id }));
        Ok(c)
    }

    fn send(&mut self, op: u32, v: &Value) {
        let text = v.to_string();
        let mut buf = Vec::with_capacity(8 + text.len());
        buf.extend_from_slice(&op.to_le_bytes());
        buf.extend_from_slice(&(text.len() as u32).to_le_bytes());
        buf.extend_from_slice(text.as_bytes());
        let _ = self.file.write_all(&buf);
        let _ = self.file.flush();
    }

    fn request(&mut self, cmd: &str, args: Value) {
        self.nonce += 1;
        let nonce = self.nonce.to_string();
        self.send(1, &json!({ "cmd": cmd, "args": args, "nonce": nonce }));
    }

    fn subscribe(&mut self, evt: &str, args: Value) {
        self.nonce += 1;
        let nonce = self.nonce.to_string();
        self.send(
            1,
            &json!({ "cmd": "SUBSCRIBE", "evt": evt, "args": args, "nonce": nonce }),
        );
    }

    fn unsubscribe(&mut self, evt: &str, args: Value) {
        self.nonce += 1;
        let nonce = self.nonce.to_string();
        self.send(
            1,
            &json!({ "cmd": "UNSUBSCRIBE", "evt": evt, "args": args, "nonce": nonce }),
        );
    }

    /// Drop the five per-channel listeners of the previous voice channel.
    fn unsubscribe_channel(&mut self, channel_id: &str) {
        if channel_id.is_empty() {
            return;
        }
        for evt in [
            "VOICE_STATE_CREATE",
            "VOICE_STATE_UPDATE",
            "VOICE_STATE_DELETE",
            "SPEAKING_START",
            "SPEAKING_STOP",
        ] {
            self.unsubscribe(evt, json!({ "channel_id": channel_id }));
        }
    }

    fn select(&mut self, channel: Option<String>) {
        let id = match channel {
            Some(id) if !id.is_empty() => Value::String(id),
            _ => Value::Null,
        };
        self.request("SELECT_VOICE_CHANNEL", json!({ "channel_id": id }));
    }

    fn set_mute(&mut self, muted: bool) {
        self.request("SET_VOICE_SETTINGS", json!({ "mute": muted }));
    }

    fn set_deaf(&mut self, deaf: bool) {
        self.request("SET_VOICE_SETTINGS", json!({ "deaf": deaf }));
    }

    fn has_scope(&self, scope: &str) -> bool {
        self.scopes.iter().any(|s| s == scope)
    }

    /// Camera button. The worker only calls this when `rpc.video.write` is
    /// granted.
    fn press_video(&mut self, shared: &Arc<Mutex<Snapshot>>) {
        dlog("TOGGLE_VIDEO");
        self.request("TOGGLE_VIDEO", json!({}));
        self.camera_on = !self.camera_on;
        self.notice.clear();
        self.publish(shared);
    }

    /// Start a screen share. Passing the foreground app's `pid` makes Discord
    /// go live on that app directly, without the window/screen picker. When no
    /// suitable app owns the foreground we fall back to Discord's own picker
    /// and bring the client forward so the modal is visible.
    fn start_screen(&mut self, shared: &Arc<Mutex<Snapshot>>) {
        match crate::system::foreground_stream_pid() {
            Some(pid) => {
                dlog(&format!("TOGGLE_SCREENSHARE pid={pid}"));
                self.request("TOGGLE_SCREENSHARE", json!({ "pid": pid }));
                self.notice = "запускаю демонстрацию…".to_string();
                self.publish(shared);
            }
            None => {
                dlog("TOGGLE_SCREENSHARE picker");
                self.request("TOGGLE_SCREENSHARE", json!({}));
                self.notice = "выбери экран или окно в Discord".to_string();
                self.publish(shared);
                crate::system::focus_discord();
            }
        }
    }

    /// Screen-share button: stop an active stream, otherwise start one.
    fn press_screen(&mut self, shared: &Arc<Mutex<Snapshot>>) {
        if self.screen_on {
            dlog("TOGGLE_SCREENSHARE stop");
            self.request("TOGGLE_SCREENSHARE", json!({}));
            self.screen_on = false;
            self.notice.clear();
            self.publish(shared);
        } else {
            self.start_screen(shared);
        }
    }

    /// Drain whatever Discord sent. Returns false when the pipe is gone.
    fn pump(&mut self, shared: &Arc<Mutex<Snapshot>>, error: &mut String) -> bool {
        loop {
            let avail = match peek(&self.file) {
                Some(n) => n,
                None => return false,
            };
            if avail == 0 {
                return true;
            }
            let want = (avail as usize).min(16 * 1024);
            let mut chunk = vec![0u8; want];
            match self.file.read(&mut chunk) {
                Ok(0) => return false,
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(_) => return false,
            }
            if !self.drain(shared, error) {
                return false;
            }
        }
    }

    fn drain(&mut self, shared: &Arc<Mutex<Snapshot>>, error: &mut String) -> bool {
        loop {
            if self.buf.len() < 8 {
                return true;
            }
            let op = u32::from_le_bytes(self.buf[0..4].try_into().unwrap());
            let len = u32::from_le_bytes(self.buf[4..8].try_into().unwrap()) as usize;
            if len > 4 * 1024 * 1024 {
                return false;
            }
            if self.buf.len() < 8 + len {
                return true;
            }
            let payload = self.buf[8..8 + len].to_vec();
            self.buf.drain(..8 + len);
            match op {
                2 => {
                    if let Ok(v) = serde_json::from_slice::<Value>(&payload) {
                        if let Some(msg) = v.get("message").and_then(Value::as_str) {
                            *error = msg.to_string();
                        }
                    }
                    return false;
                }
                3 => self.send(4, &serde_json::from_slice(&payload).unwrap_or(Value::Null)),
                0 | 1 => self.handle(&payload, shared, error),
                _ => {}
            }
        }
    }

    fn handle(&mut self, payload: &[u8], shared: &Arc<Mutex<Snapshot>>, error: &mut String) {
        let Ok(v) = serde_json::from_slice::<Value>(payload) else {
            return;
        };
        if let Some(evt) = v.get("evt").and_then(Value::as_str) {
            match evt {
                "READY" => {
                    if let Some(user) = v.get("data").and_then(|d| d.get("user")) {
                        self.self_id = user
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        self.self_name = user
                            .get("global_name")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .or_else(|| user.get("username").and_then(Value::as_str))
                            .unwrap_or_default()
                            .to_string();
                        self.self_username = user
                            .get("username")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        self.self_avatar = avatar_url(
                            &self.self_id,
                            user.get("avatar").and_then(Value::as_str).unwrap_or(""),
                        );
                    }
                    if self.token.is_empty() || self.force_auth {
                        if self.upgrade_auth {
                            patch(shared, |s| {
                                s.notice = "подтверди доступ в окне Discord…".to_string()
                            });
                        } else {
                            status(shared, Mode::Connecting, "подтверди доступ в окне Discord…");
                        }
                        self.authorize();
                    } else {
                        self.authenticate();
                    }
                    dlog(&format!("READY self={}", self.self_id));
                }
                "ERROR" => {
                    let code = v
                        .get("data")
                        .and_then(|d| d.get("code"))
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    let msg = v
                        .get("data")
                        .and_then(|d| d.get("message"))
                        .and_then(Value::as_str)
                        .unwrap_or("ошибка Discord")
                        .to_string();
                    let cmd = v.get("cmd").and_then(Value::as_str).unwrap_or("");
                    *error = msg.clone();
                    dlog(&format!("ERROR cmd={cmd} code={code} msg={msg}"));
                    if cmd == "AUTHORIZE" && self.phase == Phase::Authorizing {
                        let low = msg.to_lowercase();
                        // Discord does not know the optional camera/screen
                        // scopes: drop them and retry so the basic connection
                        // still works.
                        if !self.extra_denied && low.contains("scope") {
                            self.extra_denied = true;
                            dlog("optional scopes refused; retry with base scopes");
                            self.pending = None;
                            self.notice.clear();
                            self.begin_authorize(self.silent_auth);
                            return;
                        }
                        if self.silent_auth {
                            // A silent AUTHORIZE is rejected when the app still
                            // needs the user's consent; show the dialog.
                            if self.upgrade_auth {
                                patch(shared, |s| {
                                    s.notice = "подтверди доступ в окне Discord…".to_string()
                                });
                            } else {
                                status(
                                    shared,
                                    Mode::Connecting,
                                    "подтверди доступ в окне Discord…",
                                );
                            }
                            crate::system::focus_discord();
                            self.authorize_interactive();
                            return;
                        }
                        // The user declined the dialog.
                        let upgrade = self.upgrade_auth;
                        self.pending = None;
                        self.upgrade_auth = false;
                        if upgrade {
                            // This fresh pipe never authenticated. Drop it and
                            // reconnect with the unchanged token.
                            self.restart = true;
                            patch(shared, |s| {
                                s.notice = "доступ к камере/демонстрации не подтверждён"
                                    .to_string()
                            });
                        } else {
                            self.phase = Phase::Idle;
                            status(shared, Mode::Error, &format!("Discord: {msg}"));
                        }
                        return;
                    }
                    if self.phase == Phase::Ready {
                        // Optional requests (guild names) may be rejected on
                        // older clients; never lose the live channel for them.
                        if cmd.starts_with("TOGGLE_") {
                            self.notice = if code == 4006 {
                                "Discord отклонил запрос — сначала зайди в голосовой канал"
                                    .to_string()
                            } else {
                                format!("Discord: {msg}")
                            };
                            self.publish(shared);
                        }
                        return;
                    }
                    if cmd == "AUTHENTICATE" || code == 4006 || code == 4007 {
                        self.token.clear();
                        self.revoked = true;
                        self.phase = Phase::Idle;
                        return;
                    }
                    self.phase = Phase::Idle;
                    let detail = if msg.to_lowercase().contains("redirect") {
                        format!(
                            "Discord: {msg}. Добавь Redirect URI {REDIRECT_URI} в OAuth2 → Redirects"
                        )
                    } else if code != 0 {
                        format!("Discord: {msg} ({code})")
                    } else {
                        format!("Discord: {msg}")
                    };
                    status(shared, Mode::Error, &detail);
                }
                "VOICE_CHANNEL_SELECT" => {
                    let channel = v
                        .get("data")
                        .and_then(|d| d.get("channel_id"))
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if channel.is_empty() {
                        self.clear_channel(shared);
                    } else {
                        self.request("GET_SELECTED_VOICE_CHANNEL", json!({}));
                    }
                }
                "VOICE_STATE_CREATE" | "VOICE_STATE_UPDATE" => {
                    if self.channel_id.is_empty() {
                        return;
                    }
                    if let Some(u) = voice_user(v.get("data").unwrap_or(&Value::Null), &self.self_id
                    ) {
                        if let Some(pos) = self.users.iter().position(|x| x.id == u.id) {
                            self.users[pos] = u;
                        } else {
                            self.users.push(u);
                        }
                        self.sort_users();
                        self.publish(shared);
                    }
                }
                "VOICE_STATE_DELETE" => {
                    if self.channel_id.is_empty() {
                        return;
                    }
                    if let Some(id) = v
                        .get("data")
                        .and_then(|d| d.get("user"))
                        .and_then(|u| u.get("id"))
                        .and_then(Value::as_str)
                    {
                        self.users.retain(|u| u.id != id);
                        self.publish(shared);
                    }
                }
                "SPEAKING_START" | "SPEAKING_STOP" => {
                    if self.channel_id.is_empty() {
                        return;
                    }
                    if let Some(id) = v
                        .get("data")
                        .and_then(|d| d.get("user_id"))
                        .and_then(Value::as_str)
                    {
                        let speaking = evt == "SPEAKING_START";
                        for u in self.users.iter_mut().filter(|u| u.id == id) {
                            u.speaking = speaking;
                        }
                        self.publish(shared);
                    }
                }
                "VOICE_SETTINGS_UPDATE" => {
                    if let Some(d) = v.get("data") {
                        self.read_voice_settings(d, shared);
                    }
                }
                "VIDEO_STATE_UPDATE" => {
                    if let Some(active) = event_active(&v) {
                        self.camera_on = active;
                        self.notice.clear();
                        self.publish(shared);
                    }
                }
                "SCREENSHARE_STATE_UPDATE" => {
                    if let Some(active) = event_active(&v) {
                        self.screen_on = active;
                        self.notice.clear();
                        self.publish(shared);
                    }
                }
                _ => {}
            }
            return;
        }

        let Some(cmd) = v.get("cmd").and_then(Value::as_str) else {
            return;
        };
        match cmd {
            "AUTHORIZE" => {
                let Some(code) = v
                    .get("data")
                    .and_then(|d| d.get("code"))
                    .and_then(Value::as_str)
                else {
                    if self.phase == Phase::Authorizing {
                        *error = "доступ не подтверждён".to_string();
                        if self.upgrade_auth {
                            // This fresh pipe never authenticated; reconnect
                            // with the unchanged token.
                            self.pending = None;
                            self.upgrade_auth = false;
                            self.restart = true;
                            patch(shared, |s| {
                                s.notice = "доступ к камере/демонстрации не подтверждён"
                                    .to_string()
                            });
                        }
                    }
                    return;
                };
                let code = code.to_string();
                dlog(&format!("AUTHORIZE code received len={}", code.len()));
                self.silent_auth = false;
                self.phase = Phase::Authenticating;
                if self.upgrade_auth {
                    patch(shared, |s| {
                        s.notice = "обновляем доступ к камере/демонстрации…".to_string()
                    });
                } else {
                    status(shared, Mode::Connecting, "входим в Discord…");
                }
                match exchange_code(&self.client_id, &code, &self.verifier) {
                    Ok(fresh) => {
                        dlog("token exchange ok");
                        self.token = fresh.access.clone();
                        self.fresh_token = Some(fresh.clone());
                        let _ = self.auth_tx.send(AuthEvent::Token(fresh));
                        self.authenticate();
                    }
                    Err(e) => {
                        dlog(&format!("token exchange failed: {e}"));
                        self.phase = Phase::Idle;
                        status(shared, Mode::Error, &e);
                    }
                }
            }
            "AUTHENTICATE" => {
                dlog("AUTHENTICATE ok");
                if let Some(user) = v.get("data").and_then(|d| d.get("user")) {
                    self.self_id = user
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let name = user
                        .get("global_name")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .or_else(|| user.get("username").and_then(Value::as_str))
                        .unwrap_or_default()
                        .to_string();
                    if !name.is_empty() {
                        self.self_name = name;
                    }
                    if let Some(handle) = user.get("username").and_then(Value::as_str) {
                        if !handle.is_empty() {
                            self.self_username = handle.to_string();
                        }
                    }
                }
                self.phase = Phase::Ready;
                self.next_poll = Instant::now();
                self.scopes = v
                    .get("data")
                    .and_then(|d| d.get("scopes"))
                    .and_then(Value::as_array)
                    .map(|list| {
                        list.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                dlog(&format!("scopes={:?}", self.scopes));
                self.subscribe("VOICE_CHANNEL_SELECT", json!({}));
                self.subscribe("VOICE_SETTINGS_UPDATE", json!({}));
                if self.has_scope("rpc.video.read") {
                    self.subscribe("VIDEO_STATE_UPDATE", json!({}));
                }
                if self.has_scope("rpc.screenshare.read") {
                    self.subscribe("SCREENSHARE_STATE_UPDATE", json!({}));
                }
                self.request("GET_SELECTED_VOICE_CHANNEL", json!({}));
                self.request("GET_VOICE_SETTINGS", json!({}));
                self.request("GET_GUILDS", json!({}));
                patch(shared, |s| {
                    s.mode = Mode::Connected;
                    s.detail = "клиент подключён".to_string();
                    s.account = self.self_name.clone();
                    s.account_username = self.self_username.clone();
                    s.self_avatar = self.self_avatar.clone();
                    s.live = true;
                    s.can_video = self.has_scope(SCOPE_VIDEO);
                    s.can_screenshare = self.has_scope(SCOPE_SCREENSHARE);
                });
                self.upgrade_auth = false;
                // Re-run the button that triggered this authorization.
                match self.pending.take() {
                    Some(PendingAction::Video) if self.has_scope(SCOPE_VIDEO) => {
                        self.request("TOGGLE_VIDEO", json!({}));
                        self.camera_on = true;
                        self.notice.clear();
                        self.publish(shared);
                    }
                    Some(PendingAction::Screen) if self.has_scope(SCOPE_SCREENSHARE) => {
                        self.start_screen(shared);
                    }
                    Some(_) => {
                        self.notice =
                            "Discord не выдал доступ к камере/демонстрации".to_string();
                        self.publish(shared);
                    }
                    None => {}
                }
            }
            "GET_SELECTED_VOICE_CHANNEL" | "SELECT_VOICE_CHANNEL" => {
                let data = v.get("data").cloned().unwrap_or(Value::Null);
                self.parse_channel(&data, shared);
            }
            "GET_VOICE_SETTINGS" | "SET_VOICE_SETTINGS" => {
                if let Some(d) = v.get("data") {
                    self.read_voice_settings(d, shared);
                }
            }
            "TOGGLE_SCREENSHARE" => {
                dlog(&format!(
                    "TOGGLE_SCREENSHARE reply data={}",
                    v.get("data").cloned().unwrap_or(Value::Null)
                ));
            }
            "GET_GUILDS" => {
                if let Some(list) = v.get("data").and_then(|d| d.get("guilds")).and_then(Value::as_array)
                {
                    for g in list {
                        let id = g.get("id").and_then(Value::as_str).unwrap_or_default();
                        let name = g.get("name").and_then(Value::as_str).unwrap_or_default();
                        if !id.is_empty() && !name.is_empty() {
                            self.guilds.insert(id.to_string(), name.to_string());
                            let icon = guild_icon_url(id, g);
                            self.guild_icons.insert(id.to_string(), icon.clone());
                            if id == self.guild_id {
                                dlog(&format!(
                                    "GET_GUILDS {id} icon={}",
                                    if icon.is_empty() { "none" } else { &icon }
                                ));
                                let guild = name.to_string();
                                patch(shared, |s| {
                                    s.guild = guild;
                                    s.guild_icon = icon;
                                });
                            }
                        }
                    }
                }
            }
            "GET_GUILD" => {
                if let Some(d) = v.get("data") {
                    let id = d.get("id").and_then(Value::as_str).unwrap_or_default();
                    if !id.is_empty() {
                        let icon = guild_icon_url(id, d);
                        dlog(&format!(
                            "GET_GUILD {id} icon={}",
                            if icon.is_empty() { "none" } else { &icon }
                        ));
                        self.guild_icons.insert(id.to_string(), icon.clone());
                        if id == self.guild_id {
                            patch(shared, |s| s.guild_icon = icon);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn read_voice_settings(&mut self, d: &Value, shared: &Arc<Mutex<Snapshot>>) {
        if let Some(m) = d.get("mute").and_then(Value::as_bool) {
            self.mic = m;
        }
        if let Some(v) = d.get("deaf").and_then(Value::as_bool) {
            self.deaf = v;
        }
        let (mic, deaf) = (self.mic, self.deaf);
        patch(shared, |s| {
            s.mic_muted = mic;
            s.deafened = deaf;
        });
    }

    fn authorize(&mut self) {
        self.begin_authorize(true);
    }

    fn authorize_interactive(&mut self) {
        self.begin_authorize(false);
    }

    /// Ask Discord for a fresh OAuth code. `silent` uses `prompt=none`, which
    /// succeeds without any window when this app was authorized before and
    /// only fails (asking for consent) on the very first run.
    fn begin_authorize(&mut self, silent: bool) {
        self.phase = Phase::Authorizing;
        self.authorize_sent = Instant::now();
        self.silent_auth = silent;
        self.verifier = random_verifier();
        let challenge = b64url(&sha256(self.verifier.as_bytes()));
        let scopes: &[&str] = if self.extra_denied || !self.want_extras {
            &BASE_SCOPES
        } else {
            &SCOPES
        };
        let mut args = json!({
            "client_id": self.client_id,
            "response_type": "code",
            "scopes": scopes,
            "code_challenge": challenge,
            "code_challenge_method": "S256",
        });
        if silent {
            args["prompt"] = json!("none");
        }
        dlog(&format!(
            "AUTHORIZE silent={silent} scopes={scopes:?}"
        ));
        self.request("AUTHORIZE", args);
    }

    fn authenticate(&mut self) {
        self.phase = Phase::Authenticating;
        self.request("AUTHENTICATE", json!({ "access_token": self.token }));
    }

    fn clear_channel(&mut self, shared: &Arc<Mutex<Snapshot>>) {
        let old = std::mem::take(&mut self.subscribed);
        self.unsubscribe_channel(&old);
        self.channel_id.clear();
        self.guild_id.clear();
        self.channel.clear();
        self.users.clear();
        patch(shared, |s| {
            s.channel.clear();
            s.guild.clear();
            s.guild_icon.clear();
            s.channel_id.clear();
            s.guild_id.clear();
            s.users.clear();
            s.joined = false;
            s.camera_on = false;
            s.screen_on = false;
            s.notice.clear();
            s.mode = Mode::Connected;
            s.detail = "клиент подключён".to_string();
        });
    }

    fn parse_channel(&mut self, data: &Value, shared: &Arc<Mutex<Snapshot>>) {
        if data.is_null() {
            self.clear_channel(shared);
            return;
        }
        let channel = data
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let channel_id = data
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let guild_id = data
            .get("guild_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if channel_id.is_empty() {
            self.clear_channel(shared);
            return;
        }
        let channel_changed = self.channel_id != channel_id;
        self.channel_id = channel_id.clone();
        self.guild_id = guild_id.clone();
        // GET_GUILDS does not always include the icon, so ask for the full
        // guild record once per server when the icon is still unknown.
        let icon_known = self
            .guild_icons
            .get(&self.guild_id)
            .map(|icon| !icon.is_empty())
            .unwrap_or(false);
        if !self.guild_id.is_empty()
            && !icon_known
            && self.guild_probed.insert(self.guild_id.clone())
        {
            let gid = self.guild_id.clone();
            self.request("GET_GUILD", json!({ "guild_id": gid }));
        }
        self.channel = channel;
        self.last_channel = channel_id.clone();

        let mut users = Vec::new();
        if let Some(list) = data.get("voice_states").and_then(Value::as_array) {
            for st in list {
                if let Some(u) = voice_user(st, &self.self_id) {
                    users.push(u);
                }
            }
        }
        self.users = users;
        self.sort_users();

        if channel_changed || self.subscribed != channel_id {
            if !self.subscribed.is_empty() && self.subscribed != channel_id {
                let old = std::mem::take(&mut self.subscribed);
                self.unsubscribe_channel(&old);
            }
            self.subscribed = channel_id.clone();
            self.subscribe("VOICE_STATE_CREATE", json!({ "channel_id": channel_id }));
            self.subscribe("VOICE_STATE_UPDATE", json!({ "channel_id": channel_id }));
            self.subscribe("VOICE_STATE_DELETE", json!({ "channel_id": channel_id }));
            self.subscribe("SPEAKING_START", json!({ "channel_id": channel_id }));
            self.subscribe("SPEAKING_STOP", json!({ "channel_id": channel_id }));
        }
        self.publish(shared);
    }

    fn sort_users(&mut self) {
        self.users.sort_by_key(|u| !u.is_self);
    }

    fn publish(&self, shared: &Arc<Mutex<Snapshot>>) {
        let users = self
            .users
            .iter()
            .map(|u| User {
                name: u.name.clone(),
                username: u.username.clone(),
                muted: u.muted,
                speaking: u.speaking,
                color: avatar_color(&u.name),
                is_self: u.is_self,
                avatar: u.avatar.clone(),
            })
            .collect();
        let guild = self
            .guilds
            .get(&self.guild_id)
            .cloned()
            .unwrap_or_else(|| {
                if self.guild_id.is_empty() {
                    "Discord".to_string()
                } else {
                    "Сервер".to_string()
                }
            });
        let guild_icon = self
            .guild_icons
            .get(&self.guild_id)
            .cloned()
            .unwrap_or_default();
        let channel = self.channel.clone();
        let channel_id = self.channel_id.clone();
        let guild_id = self.guild_id.clone();
        let account = self.self_name.clone();
        let account_username = self.self_username.clone();
        let self_avatar = self.self_avatar.clone();
        let last_channel = self.last_channel.clone();
        let (mic, deaf) = (self.mic, self.deaf);
        let can_video = self.has_scope(SCOPE_VIDEO);
        let can_screenshare = self.has_scope(SCOPE_SCREENSHARE);
        let (camera_on, screen_on) = (self.camera_on, self.screen_on);
        let notice = self.notice.clone();
        let mode = if self.phase == Phase::Ready || self.upgrade_auth {
            Mode::Connected
        } else {
            Mode::Connecting
        };
        patch(shared, |s| {
            s.mode = mode;
            s.detail = if mode == Mode::Connected {
                "клиент подключён".to_string()
            } else {
                "подключаемся к Discord…".to_string()
            };
            s.guild = guild;
            s.guild_icon = guild_icon;
            s.channel = channel;
            s.channel_id = channel_id;
            s.guild_id = guild_id;
            s.users = users;
            s.joined = !self.channel_id.is_empty();
            s.live = true;
            s.mic_muted = mic;
            s.deafened = deaf;
            s.account = account;
            s.account_username = account_username;
            s.self_avatar = self_avatar;
            s.last_channel = last_channel;
            s.can_video = can_video;
            s.can_screenshare = can_screenshare;
            s.camera_on = camera_on;
            s.screen_on = screen_on;
            s.notice = notice;
        });
    }
}

fn voice_user(data: &Value, self_id: &str) -> Option<VoiceUser> {
    let user = data.get("user")?;
    let id = user.get("id").and_then(Value::as_str)?.to_string();
    let username = user
        .get("username")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let name = data
        .get("nick")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            user.get("global_name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| user.get("username").and_then(Value::as_str))
        .unwrap_or("Участник")
        .to_string();
    let muted = data.get("mute").and_then(Value::as_bool).unwrap_or(false)
        || data
            .get("self_mute")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        || data
            .get("voice_state")
            .and_then(|v| v.get("mute"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
        || data
            .get("voice_state")
            .and_then(|v| v.get("self_mute"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
    Some(VoiceUser {
        is_self: !self_id.is_empty() && id == self_id,
        avatar: avatar_url(&id, user.get("avatar").and_then(Value::as_str).unwrap_or("")),
        id,
        name,
        username,
        muted,
        speaking: false,
    })
}

fn event_active(v: &Value) -> Option<bool> {
    let data = v.get("data")?;
    let candidates = [
        Some(data),
        data.get("video"),
        data.get("screenshare"),
        data.get("stream"),
    ];
    for holder in candidates.into_iter().flatten() {
        if let Some(active) = holder.get("active").and_then(Value::as_bool) {
            return Some(active);
        }
        if let Some(active) = holder.get("enabled").and_then(Value::as_bool) {
            return Some(active);
        }
        if let Some(state) = holder.get("state").and_then(Value::as_str) {
            let low = state.to_lowercase();
            return Some(low == "active" || low == "started" || low == "streaming");
        }
    }
    None
}

fn peek(file: &File) -> Option<u32> {
    let mut avail = 0u32;
    let handle = HANDLE(file.as_raw_handle() as _);
    let ok = unsafe { PeekNamedPipe(handle, None, 0, None, Some(&mut avail), None) };
    if ok.is_ok() {
        Some(avail)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// OAuth2 helpers
// ---------------------------------------------------------------------------

fn random_verifier() -> String {
    const SET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~";
    let mut bytes = [0u8; 64];
    unsafe {
        let _ = BCryptGenRandom(None, &mut bytes, BCRYPT_USE_SYSTEM_PREFERRED_RNG);
    }
    bytes
        .iter()
        .map(|b| SET[(*b as usize) % SET.len()] as char)
        .collect()
}

fn b64url(data: &[u8]) -> String {
    const T: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(data.len() * 4 / 3 + 3);
    let mut i = 0;
    while i + 3 <= data.len() {
        let n = ((data[i] as u32) << 16) | ((data[i + 1] as u32) << 8) | data[i + 2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(T[(n >> 6) as usize & 63] as char);
        out.push(T[n as usize & 63] as char);
        i += 3;
    }
    match data.len() - i {
        1 => {
            let n = (data[i] as u32) << 16;
            out.push(T[(n >> 18) as usize & 63] as char);
            out.push(T[(n >> 12) as usize & 63] as char);
        }
        2 => {
            let n = ((data[i] as u32) << 16) | ((data[i + 1] as u32) << 8);
            out.push(T[(n >> 18) as usize & 63] as char);
            out.push(T[(n >> 12) as usize & 63] as char);
            out.push(T[(n >> 6) as usize & 63] as char);
        }
        _ => {}
    }
    out
}

fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut msg = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = [0u8; 32];
    for i in 0..8 {
        out[i * 4..i * 4 + 4].copy_from_slice(&h[i].to_be_bytes());
    }
    out
}

fn form_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn token_error(v: &Value, status: u32) -> String {
    let detail = v
        .get("error_description")
        .and_then(Value::as_str)
        .or_else(|| v.get("message").and_then(Value::as_str))
        .or_else(|| v.get("error").and_then(Value::as_str));
    match detail {
        Some(d) => {
            let low = d.to_lowercase();
            if low.contains("invalid_client") {
                format!("Discord: неверный Client ID или выключен Public Client ({d})")
            } else if low.contains("invalid_grant") {
                format!("Discord: код доступа истёк или Redirect URI не совпал ({d})")
            } else {
                format!("Discord: {d}")
            }
        }
        None => format!("Discord: HTTP {status}"),
    }
}

fn parse_token(v: &Value) -> Result<Token, String> {
    let access = v
        .get("access_token")
        .and_then(Value::as_str)
        .ok_or_else(|| "Discord не выдал токен".to_string())?
        .to_string();
    let refresh = v
        .get("refresh_token")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let expires_in = v.get("expires_in").and_then(Value::as_u64).unwrap_or(604_800);
    Ok(Token {
        access,
        refresh,
        expires_at: now_secs() + expires_in,
    })
}

fn exchange_code(client_id: &str, code: &str, verifier: &str) -> Result<Token, String> {
    let base = format!(
        "client_id={}&grant_type=authorization_code&code={}&code_verifier={}",
        form_encode(client_id),
        form_encode(code),
        form_encode(verifier)
    );
    // Discord's own RPC client sends the redirect URI with the code exchange.
    // Some applications have a different URI registered, so fall back to the
    // bare body if the first attempt is rejected for a redirect mismatch.
    let with_redirect = format!("{base}&redirect_uri={}", form_encode(REDIRECT_URI));
    dlog("exchange request: redirect_uri included");
    let (status, text) = post_form("/api/oauth2/token", &with_redirect)?;
    let v: Value = serde_json::from_str(&text)
        .map_err(|_| format!("Discord: неожиданный ответ (HTTP {status})"))?;
    if status < 400 {
        return parse_token(&v);
    }
    let err = token_error(&v, status);
    dlog(&format!("exchange attempt 1 -> {status}: {err}"));
    let retry = status == 400
        && (err.to_lowercase().contains("redirect")
            || err.to_lowercase().contains("invalid_grant")
            || err.to_lowercase().contains("invalid request"));
    if !retry {
        return Err(err);
    }
    dlog("exchange attempt 2: without redirect_uri");
    let (status, text) = post_form("/api/oauth2/token", &base)?;
    let v: Value = serde_json::from_str(&text)
        .map_err(|_| format!("Discord: неожиданный ответ (HTTP {status})"))?;
    if status >= 400 {
        let err = token_error(&v, status);
        dlog(&format!("exchange attempt 2 -> {status}: {err}"));
        return Err(err);
    }
    parse_token(&v)
}

fn refresh_token(client_id: &str, refresh: &str) -> Result<Token, String> {
    if refresh.is_empty() {
        return Err("нет refresh token".to_string());
    }
    let body = format!(
        "client_id={}&grant_type=refresh_token&refresh_token={}",
        form_encode(client_id),
        form_encode(refresh)
    );
    let (status, text) = post_form("/api/oauth2/token", &body)?;
    let v: Value = serde_json::from_str(&text)
        .map_err(|_| format!("Discord: неожиданный ответ (HTTP {status})"))?;
    if status >= 400 {
        return Err(token_error(&v, status));
    }
    parse_token(&v)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn win_err(what: &str) -> String {
    let e = std::io::Error::last_os_error();
    format!("{what}: {e}")
}

struct WinHandle(*mut core::ffi::c_void);
impl Drop for WinHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn post_form(path: &str, body: &str) -> Result<(u32, String), String> {
    let agent = wide("WinIsland/1.0");
    let host = wide("discord.com");
    let path_w = wide(path);
    let verb = wide("POST");
    let headers = "Content-Type: application/x-www-form-urlencoded\r\n";
    let headers_w: Vec<u16> = headers.encode_utf16().collect();
    let body = body.as_bytes();

    unsafe {
        let session = WinHandle(WinHttpOpen(
            PCWSTR(agent.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ));
        if session.0.is_null() {
            return Err(win_err("WinHttpOpen"));
        }
        let _ = WinHttpSetTimeouts(session.0, 8000, 8000, 15000, 30000);

        let connect = WinHandle(WinHttpConnect(
            session.0,
            PCWSTR(host.as_ptr()),
            443,
            0,
        ));
        if connect.0.is_null() {
            return Err(win_err("WinHttpConnect"));
        }

        let request = WinHandle(WinHttpOpenRequest(
            connect.0,
            PCWSTR(verb.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ));
        if request.0.is_null() {
            return Err(win_err("WinHttpOpenRequest"));
        }

        WinHttpSendRequest(
            request.0,
            Some(&headers_w),
            Some(body.as_ptr() as *const core::ffi::c_void),
            body.len() as u32,
            body.len() as u32,
            0,
        )
        .map_err(|e| format!("WinHttpSendRequest: {e}"))?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())
            .map_err(|e| format!("WinHttpReceiveResponse: {e}"))?;

        let mut status = 0u32;
        let mut len = std::mem::size_of::<u32>() as u32;
        let _ = WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut core::ffi::c_void),
            &mut len,
            std::ptr::null_mut(),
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
                chunk.as_mut_ptr() as *mut core::ffi::c_void,
                want as u32,
                &mut read,
            )
            .map_err(|e| format!("WinHttpReadData: {e}"))?;
            if read == 0 {
                break;
            }
            chunk.truncate(read as usize);
            bytes.extend_from_slice(&chunk);
            if bytes.len() > 1024 * 1024 {
                break;
            }
        }
        Ok((status, String::from_utf8_lossy(&bytes).into_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_known_vector() {
        let got = sha256(b"abc");
        let hex: String = got.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn pkce_challenge_is_unpadded_base64url() {
        let challenge = b64url(&sha256(b"test-verifier"));
        assert!(!challenge.contains('='));
        assert!(!challenge.contains('+'));
        assert!(!challenge.contains('/'));
        assert_eq!(challenge.len(), 43);
    }

    #[test]
    fn form_encoding_escapes_separators() {
        assert_eq!(form_encode("a b+c"), "a+b%2Bc");
    }

    #[test]
    fn voice_user_keeps_nick_and_username() {
        let data = json!({
            "nick": "FENYA",
            "mute": false,
            "user": {
                "id": "42",
                "username": "fenya",
                "global_name": "Fenya",
                "avatar": "abc"
            }
        });
        let u = voice_user(&data, "42").expect("user");
        assert_eq!(u.name, "FENYA");
        assert_eq!(u.username, "fenya");
        assert!(u.is_self);
        assert!(u.avatar.contains("avatars/42/abc"));
    }

    #[test]
    fn guild_icon_accepts_url_and_hash() {
        let by_url = json!({ "id": "1", "icon_url": "https://cdn.discordapp.com/icons/1/x.png" });
        assert_eq!(
            guild_icon_url("1", &by_url),
            "https://cdn.discordapp.com/icons/1/x.png"
        );

        let by_hash = json!({ "id": "1", "icon": "abc" });
        assert_eq!(
            guild_icon_url("1", &by_hash),
            "https://cdn.discordapp.com/icons/1/abc.png?size=128"
        );

        let animated = json!({ "id": "1", "icon": "a_abc" });
        assert!(guild_icon_url("1", &animated).ends_with(".gif?size=128"));

        let none = json!({ "id": "1" });
        assert!(guild_icon_url("1", &none).is_empty());
    }
}
