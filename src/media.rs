// Now playing information via the Windows SMTC API, plus transport controls.
// Everything runs on a worker thread so the render loop never blocks.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager;
use windows::Storage::Streams::DataReader;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

#[derive(Clone, Copy, Debug)]
pub enum Cmd {
    Toggle,
    Next,
    Prev,
    Seek(f64),
}

#[derive(Clone, Default)]
pub struct Snapshot {
    pub has: bool,
    pub title: String,
    pub artist: String,
    pub playing: bool,
    /// Anchor position in seconds; the live position is extrapolated from `at`.
    pub pos: f64,
    /// Last raw position reported by the player, used to detect real updates.
    pub reported: f64,
    pub len: f64,
    pub thumb: Option<Vec<u8>>,
    pub thumb_key: String,
    pub at: Option<Instant>,
    pub version: u64,
}

pub struct Media {
    pub shared: Arc<Mutex<Snapshot>>,
    pub tx: Sender<Cmd>,
}

pub fn start() -> Media {
    let shared = Arc::new(Mutex::new(Snapshot::default()));
    let (tx, rx) = channel::<Cmd>();
    let shared2 = shared.clone();
    thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        run(shared2, rx);
    });
    Media { shared, tx }
}

fn run(shared: Arc<Mutex<Snapshot>>, rx: Receiver<Cmd>) {
    let manager = unsafe {
        GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
            .and_then(|op| op.get())
            .ok()
    };
    let mut last_key = String::new();
    // Chromium-based players (SoundCloud, Spotify web, browsers) publish the
    // track title immediately but attach the artwork a moment later. Keep
    // asking for a few seconds after a track change instead of giving up on
    // the first empty reply.
    let mut thumb_tries = 0u32;
    let mut version = 0u64;
    let mut last_poll = Instant::now() - Duration::from_secs(5);
    let mut session: Option<windows::Media::Control::GlobalSystemMediaTransportControlsSession> = None;

    loop {
        while let Ok(cmd) = rx.try_recv() {
            if let Some(s) = &session {
                unsafe {
                    match cmd {
                        Cmd::Toggle => {
                            let playing = s
                                .GetPlaybackInfo()
                                .map(|p| p.PlaybackStatus().map(|st| st.0 == 4).unwrap_or(false))
                                .unwrap_or(false);
                            if playing {
                                let _ = s.TryPauseAsync().and_then(|op| op.get());
                            } else {
                                let _ = s.TryPlayAsync().and_then(|op| op.get());
                            }
                        }
                        Cmd::Next => {
                            let _ = s.TrySkipNextAsync().and_then(|op| op.get());
                        }
                        Cmd::Prev => {
                            let _ = s.TrySkipPreviousAsync().and_then(|op| op.get());
                        }
                        Cmd::Seek(f) => {
                            if let Ok(tl) = s.GetTimelineProperties() {
                                let start = tl.StartTime().map(|t| t.Duration as f64).unwrap_or(0.0);
                                let end = tl.EndTime().map(|t| t.Duration as f64).unwrap_or(0.0);
                                let target = start + (end - start) * f.clamp(0.0, 1.0);
                                let _ = s.TryChangePlaybackPositionAsync(target as i64).and_then(|op| op.get());
                            }
                        }
                    }
                }
            }
            last_poll = Instant::now() - Duration::from_secs(5);
        }

        if last_poll.elapsed() >= Duration::from_millis(220) {
            last_poll = Instant::now();
            version += 1;
            poll(&manager, &shared, &mut session, &mut last_key, &mut thumb_tries, version);
        }

        thread::sleep(Duration::from_millis(50));
    }
}

fn poll(
    manager: &Option<GlobalSystemMediaTransportControlsSessionManager>,
    shared: &Arc<Mutex<Snapshot>>,
    session: &mut Option<windows::Media::Control::GlobalSystemMediaTransportControlsSession>,
    last_key: &mut String,
    thumb_tries: &mut u32,
    version: u64,
) {
    let cur = manager.as_ref().and_then(|m| unsafe { m.GetCurrentSession().ok() });
    let Some(cur) = cur else {
        let mut s = shared.lock().unwrap();
        if s.has {
            *s = Snapshot { version, ..Default::default() };
            s.at = Some(Instant::now());
        }
        *session = None;
        last_key.clear();
        *thumb_tries = 0;
        return;
    };

    // Voice-chat apps (Discord, TeamSpeak, calls) can expose a media session
    // while somebody is talking. They must not drive the island's player or
    // equalizer, so treat them as "nothing is playing".
    let source = unsafe {
        cur.SourceAppUserModelId()
            .map(|id| id.to_string())
            .unwrap_or_default()
    };
    if crate::system::is_voice_app(&source) {
        let mut s = shared.lock().unwrap();
        if s.has {
            *s = Snapshot { version, ..Default::default() };
            s.at = Some(Instant::now());
        }
        *session = None;
        last_key.clear();
        *thumb_tries = 0;
        return;
    }

    let props = unsafe { cur.TryGetMediaPropertiesAsync().and_then(|op| op.get()).ok() };
    let (title, artist, key) = match props {
        Some(p) => {
            let t = unsafe { p.Title().map(|h| h.to_string()).unwrap_or_default() };
            let a = unsafe { p.Artist().map(|h| h.to_string()).unwrap_or_default() };
            let k = format!("{}|{}", t, a);
            (t, a, k)
        }
        None => (String::new(), String::new(), String::new()),
    };

    let pb = unsafe { cur.GetPlaybackInfo().ok() };
    let playing = pb
        .map(|p| unsafe { p.PlaybackStatus().map(|st| st.0 == 4).unwrap_or(false) })
        .unwrap_or(false);
    let mut pos = 0.0;
    let mut len = 0.0;
    if let Ok(tl) = unsafe { cur.GetTimelineProperties() } {
        let start = unsafe { tl.StartTime().map(|t| t.Duration as f64).unwrap_or(0.0) };
        let end = unsafe { tl.EndTime().map(|t| t.Duration as f64).unwrap_or(0.0) };
        let p = unsafe { tl.Position().map(|t| t.Duration as f64).unwrap_or(0.0) };
        len = ((end - start) / 10_000_000.0).max(0.0);
        pos = ((p - start) / 10_000_000.0).clamp(0.0, if len > 0.0 { len } else { f64::MAX });
    }

    *session = Some(cur.clone());

    let mut thumb = None;
    if key != *last_key {
        *last_key = key.clone();
        *thumb_tries = 0;
    }
    // A track that was paused when it changed may publish its artwork only
    // after playback resumes, so reopen the retry window on pause -> play.
    if playing && !shared.lock().unwrap().playing {
        *thumb_tries = 0;
    }
    // Ask repeatedly for a few seconds: the artwork often shows up only after
    // the player has finished downloading it (Chromium exposes metadata
    // first, the thumbnail stream a moment later).
    if !key.is_empty() && *thumb_tries < THUMB_TRIES {
        thumb = fetch_thumb(&cur);
        if let Some(bytes) = &thumb {
            crate::render::log(&format!("thumb: loaded {} bytes", bytes.len()));
            *thumb_tries = THUMB_TRIES;
        } else {
            *thumb_tries += 1;
            if *thumb_tries == THUMB_TRIES {
                crate::render::log("thumb: unavailable for the current track");
            }
        }
    }

    let now = Instant::now();
    let mut s = shared.lock().unwrap();
    let track_changed =
        !s.has || s.title != title || s.artist != artist || s.thumb_key != key;
    let playing_changed = s.playing != playing;
    let reported_changed = (pos - s.reported).abs() >= 0.3;
    let predicted = s.pos
        + if s.playing {
            s.at
                .map(|at| now.saturating_duration_since(at).as_secs_f64())
                .unwrap_or(0.0)
        } else {
            0.0
        };
    if track_changed || playing_changed || reported_changed {
        // New track, pause/resume or a real position update (seek): re-anchor
        // the timeline.  When the player freezes its reported position we keep
        // the anchor and let the UI extrapolate, so the bar keeps moving.
        let anchor = if playing_changed && !playing { predicted } else { pos };
        s.pos = anchor.clamp(0.0, if len > 0.0 { len } else { f64::MAX });
        s.at = Some(now);
    }
    s.has = !title.is_empty() || !key.is_empty();
    s.title = title;
    s.artist = artist;
    s.playing = playing;
    s.len = len;
    s.reported = pos;
    s.version = version;
    if let Some(bytes) = thumb {
        s.thumb = Some(bytes);
        s.thumb_key = key;
    } else if s.thumb_key != key {
        s.thumb = None;
        s.thumb_key = key.clone();
    }
}

const THUMB_TRIES: u32 = 25;

fn fetch_thumb(
    session: &windows::Media::Control::GlobalSystemMediaTransportControlsSession,
) -> Option<Vec<u8>> {
    unsafe {
        let props = session
            .TryGetMediaPropertiesAsync()
            .and_then(|op| op.get())
            .ok()?;
        // While Chromium is still downloading the artwork this returns an empty
        // reference, which the `windows` crate surfaces as a "successful"
        // error. That is the normal waiting case, so no log line here.
        let thumb = props.Thumbnail().ok()?;
        let stream = thumb
            .OpenReadAsync()
            .and_then(|op| op.get())
            .map_err(|e| crate::render::log(&format!("thumb: open failed {:?}", e)))
            .ok()?;
        let size = stream.Size().ok()? as usize;
        if size == 0 {
            return None;
        }
        if size > 8 * 1024 * 1024 {
            crate::render::log(&format!("thumb: bad size {}", size));
            return None;
        }
        let reader = DataReader::CreateDataReader(&stream).ok()?;
        let loaded = reader.LoadAsync(size as u32).and_then(|op| op.get()).ok()?;
        if loaded == 0 {
            return None;
        }
        if loaded as usize != size {
            crate::render::log(&format!("thumb: loaded {} of {}", loaded, size));
        }
        let mut buf = vec![0u8; loaded as usize];
        reader.ReadBytes(&mut buf).ok()?;
        Some(buf)
    }
}
