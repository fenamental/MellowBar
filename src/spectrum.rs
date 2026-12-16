// Real-time spectrum analyzer for the collapsed island equalizer.
//
// Windows only exposes a single loudness value through the audio session
// meters, which makes every bar move in lockstep (a "volume bar", not an
// equalizer). To get bars that jump independently on bass hits and hi-hats we
// capture the default output loopback through WASAPI, decode the mix to mono
// and run a small FFT over the last ~21 ms of audio. Six log-spaced bands are
// published as raw amplitudes; the app derives the animated heights from them.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

/// Number of spectrum bands. Must match `app::EQ_BARS`.
pub const BANDS: usize = 6;

/// Log-spaced band edges in Hz: sub-bass, bass, low-mid, mid, presence, air.
const EDGES: [f32; BANDS + 1] = [40.0, 110.0, 280.0, 700.0, 1800.0, 5000.0, 14000.0];

/// FFT window. At 48 kHz this is ~21 ms, short enough for beats to register
/// as a single frame and long enough for useful bass resolution.
const FFT_N: usize = 1024;

static LEVELS: Mutex<[f32; BANDS]> = Mutex::new([0.0; BANDS]);
static READY: AtomicBool = AtomicBool::new(false);
static STARTED: AtomicBool = AtomicBool::new(false);
/// Set while a music session is playing. The analyzer does not touch WASAPI
/// when nothing is playing, so a paused player costs nothing.
static WANTED: AtomicBool = AtomicBool::new(false);

/// Manual-reset is not needed; WASAPI signals the event for every packet.
struct Event(windows::Win32::Foundation::HANDLE);

impl Event {
    fn new() -> windows::core::Result<Self> {
        use windows::core::PCWSTR;
        use windows::Win32::System::Threading::CreateEventW;
        unsafe { Ok(Self(CreateEventW(None, false, false, PCWSTR::null())?)) }
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

/// Latest smoothed band amplitudes (linear, arbitrary units), or `None` while
/// the capture thread has not produced a frame yet (device missing, still
/// starting, capture failed). The caller falls back to the session peak meter.
pub fn levels() -> Option<[f32; BANDS]> {
    if !READY.load(Ordering::Relaxed) {
        return None;
    }
    LEVELS.lock().ok().map(|v| *v)
}

/// Tells the analyzer whether music is playing right now.
pub fn set_active(active: bool) {
    WANTED.store(active, Ordering::Relaxed);
}

/// Starts the loopback analyzer once. Cheap to call repeatedly.
pub fn start() {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = thread::Builder::new()
        .name("di-spectrum".into())
        .spawn(run);
}

fn run() {
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
    unsafe {
        // The UI thread uses OLE/STA; the analyzer lives on its own MTA thread.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    loop {
        if !WANTED.load(Ordering::Relaxed) {
            if READY.swap(false, Ordering::Relaxed) {
                if let Ok(mut slot) = LEVELS.lock() {
                    *slot = [0.0; BANDS];
                }
            }
            thread::sleep(Duration::from_millis(150));
            continue;
        }
        match capture() {
            Ok(()) => {
                // The loopback stream went quiet: Windows parks the audio
                // engine when nothing is rendering, and the old client never
                // sees data again. Drop the stale bands and open a fresh
                // client; the next sound is then captured immediately.
                if let Ok(mut slot) = LEVELS.lock() {
                    *slot = [0.0; BANDS];
                }
                if std::env::var_os("DI_DEBUG_SPECTRUM").is_some() {
                    crate::render::log("spectrum: idle, reconnecting");
                }
                thread::sleep(Duration::from_millis(2000));
            }
            Err(err) => {
                crate::render::log(&format!("spectrum: stopped: {err}"));
                thread::sleep(Duration::from_millis(1500));
            }
        }
    }
}

/// Opens the default output in loopback mode and analyzes it until the device
/// goes away or the capture fails.
fn capture() -> Result<(), String> {
    use std::ptr;
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::Media::Audio::{
        eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator,
        MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    };
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

    unsafe {
        let enumerator = CoCreateInstance::<_, IMMDeviceEnumerator>(
            &MMDeviceEnumerator,
            None,
            CLSCTX_ALL,
        )
        .map_err(|e| format!("enumerator: {e}"))?;
        let device = enumerator
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .map_err(|e| format!("device: {e}"))?;
        let client = device
            .Activate::<IAudioClient>(CLSCTX_ALL, None)
            .map_err(|e| format!("activate: {e}"))?;
        let format_ptr = client
            .GetMixFormat()
            .map_err(|e| format!("mix format: {e}"))?;
        let format = ptr::read_unaligned(format_ptr);

        let rate = format.nSamplesPerSec as f32;
        let channels = format.nChannels as usize;
        let bits = format.wBitsPerSample;
        let tag = format.wFormatTag;
        // 0xFFFE = WAVE_FORMAT_EXTENSIBLE; its SubFormat GUID starts right
        // after the 18-byte header + 2-byte samples + 4-byte channel mask.
        // The GUID has to be read before the format buffer is freed.
        let float = tag == 3
            || (tag == 0xFFFE && {
                let guid = (format_ptr as *const u8).add(24);
                ptr::read_unaligned(guid as *const u32) == 3
                    && ptr::read_unaligned((guid as *const u32).add(1)) == 0x0010_0000
            });
        CoTaskMemFree(Some(format_ptr as *const _));
        // 24-bit packed is rare on modern outputs; treat it as unsupported
        // rather than decoding garbage.
        let sample_bytes = match (float, bits) {
            (true, 32) => 4,
            (false, 16) => 2,
            (false, 32) => 4,
            _ => return Err(format!("unsupported mix format tag={tag} bits={bits}")),
        };
        let block = format.nBlockAlign as usize;
        if channels == 0 || block < channels * sample_bytes || rate < 8000.0 {
            return Err(format!(
                "bad mix format ch={channels} block={block} rate={rate}"
            ));
        }

        // Event-driven capture: we only ask for packets after Windows signals
        // that some are ready, so an idle output can never block the analyzer.
        let event = Event::new().map_err(|e| format!("event: {e}"))?;
        client
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                10_000_000,
                0,
                format_ptr,
                None,
            )
            .map_err(|e| format!("init: {e}"))?;
        client
            .SetEventHandle(event.0)
            .map_err(|e| format!("event handle: {e}"))?;
        let capture = client
            .GetService::<IAudioCaptureClient>()
            .map_err(|e| format!("capture service: {e}"))?;
        client.Start().map_err(|e| format!("start: {e}"))?;

        crate::render::log(&format!(
            "spectrum: loopback rate={rate} ch={channels} bits={bits} float={float}"
        ));

        let mut analyzer = Analyzer::new(rate);
        let mut samples: Vec<f32> = Vec::with_capacity(FFT_N * 2);
        let silent = AUDCLNT_BUFFERFLAGS_SILENT.0 as u32;
        let mut next_log = Instant::now();
        let mut last_packet = Instant::now();
        let debugging = std::env::var_os("DI_DEBUG_SPECTRUM").is_some();
        let tracing = std::env::var_os("DI_TRACE_SPECTRUM").is_some();
        let mut next_trace = Instant::now();

        loop {
            // Wait up to 150 ms for a packet; a timeout just means the output
            // is quiet right now.
            let wait = windows::Win32::System::Threading::WaitForSingleObject(event.0, 150);
            if wait == windows::Win32::Foundation::WAIT_OBJECT_0 {
                let mut pending =
                    capture.GetNextPacketSize().map_err(|e| format!("size: {e}"))?;
                while pending > 0 {
                    last_packet = Instant::now();
                    let mut data: *mut u8 = ptr::null_mut();
                    let mut frames = 0u32;
                    let mut flags = 0u32;
                    capture
                        .GetBuffer(&mut data, &mut frames, &mut flags, None, None)
                        .map_err(|e| format!("buffer: {e}"))?;
                    if frames > 0 && !data.is_null() {
                        let muted = flags & silent != 0;
                        let bytes = frames as usize * block;
                        let raw = std::slice::from_raw_parts(data, bytes);
                        if muted {
                            samples.resize(samples.len() + frames as usize, 0.0);
                        } else {
                            decode(
                                raw,
                                frames as usize,
                                channels,
                                block,
                                sample_bytes,
                                float,
                                &mut samples,
                            );
                        }
                    }
                    capture
                        .ReleaseBuffer(frames)
                        .map_err(|e| format!("release: {e}"))?;
                    pending = capture
                        .GetNextPacketSize()
                        .map_err(|e| format!("size: {e}"))?;
                }
            }

            if last_packet.elapsed() > Duration::from_millis(1500) {
                let _ = client.Stop();
                return Ok(());
            }
            if tracing && Instant::now() >= next_trace {
                next_trace = Instant::now() + Duration::from_secs(5);
                crate::render::log(&format!(
                    "spectrum: heartbeat samples={} since_packet={}ms",
                    samples.len(),
                    last_packet.elapsed().as_millis()
                ));
            }

            if samples.len() >= FFT_N {
                analyzer.push(&samples);
                // Keep half a window for overlap so the analyzer runs at the
                // capture rate instead of once per window.
                let keep = FFT_N / 2;
                let drop = samples.len() - keep;
                samples.drain(0..drop);
                let bands = analyzer.bands();
                if let Ok(mut slot) = LEVELS.lock() {
                    *slot = bands;
                }
                READY.store(true, Ordering::Relaxed);
                if debugging && Instant::now() >= next_log {
                    next_log = Instant::now() + Duration::from_millis(900);
                    crate::render::log(&format!(
                        "spec {:.4} {:.4} {:.4} {:.4} {:.4} {:.4}",
                        bands[0], bands[1], bands[2], bands[3], bands[4], bands[5]
                    ));
                }
            }
        }
    }
}

/// Turns interleaved PCM into mono floats appended to `out`.
fn decode(
    raw: &[u8],
    frames: usize,
    channels: usize,
    block: usize,
    sample_bytes: usize,
    float: bool,
    out: &mut Vec<f32>,
) {
    let stride = block;
    out.reserve(frames);
    for f in 0..frames {
        let base = f * stride;
        let mut sum = 0.0f32;
        for c in 0..channels {
            let at = base + c * sample_bytes;
            if at + sample_bytes > raw.len() {
                break;
            }
            let v = if float {
                f32::from_le_bytes([raw[at], raw[at + 1], raw[at + 2], raw[at + 3]])
            } else if sample_bytes == 2 {
                i16::from_le_bytes([raw[at], raw[at + 1]]) as f32 / 32768.0
            } else {
                i32::from_le_bytes([raw[at], raw[at + 1], raw[at + 2], raw[at + 3]]) as f32
                    / 2147483648.0
            };
            sum += v;
        }
        out.push(sum / channels as f32);
    }
}

/// Radix-2 FFT plus band power binning. All buffers are allocated once.
struct Analyzer {
    n: usize,
    cos: Vec<f32>,
    sin: Vec<f32>,
    window: Vec<f32>,
    re: Vec<f32>,
    im: Vec<f32>,
    band_bins: [(usize, usize); BANDS],
    smoothed: [f32; BANDS],
}

impl Analyzer {
    fn new(rate: f32) -> Self {
        let n = FFT_N;
        let cos = (0..n / 2)
            .map(|i| (2.0 * std::f32::consts::PI * i as f32 / n as f32).cos())
            .collect();
        let sin = (0..n / 2)
            .map(|i| (2.0 * std::f32::consts::PI * i as f32 / n as f32).sin())
            .collect();
        let window = (0..n)
            .map(|i| {
                0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / n as f32).cos()
            })
            .collect();
        let hz = rate / n as f32;
        let mut band_bins = [(0usize, 0usize); BANDS];
        for i in 0..BANDS {
            let lo = (EDGES[i] / hz).round().max(1.0) as usize;
            let hi = (EDGES[i + 1] / hz).round().max(lo as f32 + 1.0) as usize;
            band_bins[i] = (lo.min(n / 2 - 1), hi.min(n / 2));
        }
        Self {
            n,
            cos,
            sin,
            window,
            re: vec![0.0; n],
            im: vec![0.0; n],
            band_bins,
            smoothed: [0.0; BANDS],
        }
    }

    /// Runs an FFT over the newest `FFT_N` samples and updates the bands.
    fn push(&mut self, samples: &[f32]) {
        let n = self.n;
        let start = samples.len() - n;
        for i in 0..n {
            self.re[i] = samples[start + i] * self.window[i];
            self.im[i] = 0.0;
        }
        self.transform();
        for i in 0..BANDS {
            let (lo, hi) = self.band_bins[i];
            let mut power = 0.0f32;
            for k in lo..hi {
                power += self.re[k] * self.re[k] + self.im[k] * self.im[k];
            }
            let amp = (power / (hi - lo).max(1) as f32).sqrt();
            // Fast attack / slower release in the analyzer keeps the pixel
            // bars from flickering while still punching on transients.
            let a = if amp > self.smoothed[i] { 0.62 } else { 0.20 };
            self.smoothed[i] += (amp - self.smoothed[i]) * a;
        }
    }

    fn bands(&self) -> [f32; BANDS] {
        self.smoothed
    }

    /// In-place iterative Cooley-Tukey FFT.
    fn transform(&mut self) {
        let n = self.n;
        let mut j = 0usize;
        for i in 1..n {
            let mut bit = n >> 1;
            while j & bit != 0 {
                j ^= bit;
                bit >>= 1;
            }
            j |= bit;
            if i < j {
                self.re.swap(i, j);
                self.im.swap(i, j);
            }
        }
        let mut len = 2;
        while len <= n {
            let half = len / 2;
            let step = n / len;
            for i in (0..n).step_by(len) {
                for k in 0..half {
                    let tw = k * step;
                    let (c, s) = (self.cos[tw], -self.sin[tw]);
                    let a = i + k;
                    let b = a + half;
                    let br = self.re[b] * c - self.im[b] * s;
                    let bi = self.re[b] * s + self.im[b] * c;
                    self.re[b] = self.re[a] - br;
                    self.im[b] = self.im[a] - bi;
                    self.re[a] += br;
                    self.im[a] += bi;
                }
            }
            len <<= 1;
        }
    }
}
