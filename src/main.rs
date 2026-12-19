#![windows_subsystem = "windows"]

mod app;
mod agent;
mod ai;
mod appicon;
mod backdrop;
mod discord;
mod drag;
mod dup;
mod icons;
mod media;
mod quick;
mod render;
mod settings_ui;
mod spectrum;
mod system;
mod tools;
mod ui;
mod update;
mod weather;

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::{Duration, Instant, SystemTime};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::HBRUSH;
use windows::Win32::System::DataExchange::{AddClipboardFormatListener, RemoveClipboardFormatListener};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{AttachThreadInput, CreateMutexW, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::{GetDpiForSystem, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetKeyState, RegisterHotKey, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent,
    UnregisterHotKey, HOT_KEY_MODIFIERS, TME_LEAVE, TRACKMOUSEEVENT, VK_C, VK_CONTROL, VK_SHIFT,
    VK_V,
};
use windows::Win32::UI::Shell::{
    DragAcceptFiles, DragFinish, DragQueryFileW, HDROP, Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP,
    NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use app::{App, Tab, WIN_H, WIN_H_MAX, WIN_W};
use render::{Color, Renderer};
use system::{IslandShape, IslandSkin, IslandTheme};

const WM_TRAY: u32 = WM_APP + 1;
/// Sent by a second launch of the exe: reveal the island and replay the
/// greeting, so double-clicking the icon always shows the animation.
const WM_REPLAY_WELCOME: u32 = WM_APP + 2;
/// Global hotkey id for the quick-launch palette.
const HOTKEY_QUICK: i32 = 0x51;
static mut APP_PTR: *mut App = null_mut();
/// Window that had focus before the timer field stole it, so we can hand it back.
static PREV_FG: AtomicIsize = AtomicIsize::new(0);

/// Make the layered island active just long enough to accept keyboard input.
/// The window is created with WS_EX_NOACTIVATE, so it has to be dropped while
/// the custom timer field is focused.
unsafe fn activate_input(hwnd: HWND) {
    let prev = GetForegroundWindow();
    if !prev.0.is_null() && prev.0 != hwnd.0 {
        PREV_FG.store(prev.0 as isize, Ordering::Relaxed);
    }
    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    let noact = WS_EX_NOACTIVATE.0 as isize;
    if ex & noact != 0 {
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex & !noact);
    }
    // A layered no-activate window is not allowed to steal the foreground on
    // its own, so temporarily join the foreground thread's input queue.
    let fg_thread = if prev.0.is_null() {
        0
    } else {
        GetWindowThreadProcessId(prev, None)
    };
    let my_thread = GetCurrentThreadId();
    let joined = fg_thread != 0 && fg_thread != my_thread;
    if joined {
        let _ = AttachThreadInput(fg_thread, my_thread, true);
    }
    let _ = SetForegroundWindow(hwnd);
    let _ = SetFocus(hwnd);
    if joined {
        let _ = AttachThreadInput(fg_thread, my_thread, false);
    }
}

unsafe fn restore_noactivate(hwnd: HWND) {
    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    let noact = WS_EX_NOACTIVATE.0 as isize;
    if ex & noact == 0 {
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | noact);
    }
}

unsafe fn release_input(hwnd: HWND, give_back: bool) {
    restore_noactivate(hwnd);
    let _ = SetFocus(HWND(std::ptr::null_mut()));
    let prev = PREV_FG.load(Ordering::Relaxed);
    if give_back && prev != 0 {
        let prev = HWND(prev as *mut c_void);
        if IsWindow(prev).as_bool() {
            let _ = SetForegroundWindow(prev);
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if !ptr.is_null() {
        let app = &mut *ptr;
        match msg {
            WM_CHAR => {
                let was = app.timer_input_focused;
                if app.on_timer_char(w.0 as u32) {
                    if was && !app.timer_input_focused {
                        release_input(hwnd, true);
                    }
                    return LRESULT(0);
                }
                let was_note = app.note_focused;
                if app.on_note_char(w.0 as u32) {
                    if was_note && !app.note_focused {
                        release_input(hwnd, true);
                    }
                    return LRESULT(0);
                }
                let was_chat = app.chat_focused;
                if app.on_chat_char(w.0 as u32) {
                    if was_chat && !app.chat_focused {
                        release_input(hwnd, true);
                    }
                    return LRESULT(0);
                }
                let was_ai = app.ai_focus.is_some();
                if app.on_ai_char(w.0 as u32) {
                    if was_ai && app.ai_focus.is_none() {
                        release_input(hwnd, true);
                    }
                    return LRESULT(0);
                }
                let was_weather = app.weather_focused;
                if app.on_weather_char(w.0 as u32) {
                    if was_weather && !app.weather_focused {
                        release_input(hwnd, true);
                    }
                    return LRESULT(0);
                }
            }
            WM_KEYDOWN => {
                let key = w.0 as u16;
                let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
                let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
                // Ctrl+C with no active field copies the selected chat text.
                if ctrl && key == VK_C.0 && app.active_edit().is_none() {
                    if app.copy_chat_selection() {
                        return LRESULT(0);
                    }
                }
                if let Some(target) = app.active_edit() {
                    if ctrl && key == VK_V.0 {
                        // Ctrl+V: paste into whichever field has the keyboard.
                        if let Some(text) = system::read_clipboard_text(hwnd) {
                            match target {
                                app::EditTarget::Timer => app.paste_timer_input(&text),
                                app::EditTarget::Note => app.paste_note_text(&text),
                                app::EditTarget::Chat => app.paste_chat(&text),
                                app::EditTarget::Ai => app.paste_ai(&text),
                                app::EditTarget::Weather => app.paste_weather(&text),
                            }
                        }
                        return LRESULT(0);
                    }
                    if app.on_edit_key(key, ctrl, shift) {
                        return LRESULT(0);
                    }
                }
            }
            WM_KILLFOCUS => {
                app.unfocus_timer_input();
                app.unfocus_note();
                app.unfocus_chat();
                app.unfocus_ai();
                app.unfocus_weather();
                restore_noactivate(hwnd);
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
                let x = (l.0 as i32 & 0xFFFF) as i16 as f32 / app.scale;
                let y = ((l.0 >> 16) as i32 & 0xFFFF) as i16 as f32 / app.scale;
                app.on_move(x, y);
                // Dragging a page scrollbar's thumb.
                if app.scroll_drag.is_some() {
                    app.drag_scroll(y);
                }
                // Mouse selection inside any writable field.
                if app.text_drag.is_some() {
                    app.drag_text(x, y);
                }
                // Drag-selecting text inside a conversation bubble.
                if app.chat_selecting {
                    app.drag_chat_select(x, y);
                }
                // A held file row turns into a real OLE drag after a few pixels.
                if let Some((i, sx, sy)) = app.file_drag {
                    if (x - sx).abs().max((y - sy).abs()) > 6.0 {
                        app.file_drag = None;
                        app.press = None;
                        app.hover = None;
                        app.dirty = true;
                        if let Some(path) = app.files.get(i).cloned() {
                            drag::drag_file(hwnd, &path);
                        }
                        app.on_leave();
                    }
                }
                return LRESULT(0);
            }
            675 => {
                app.on_leave();
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let x = (l.0 as i32 & 0xFFFF) as i16 as f32 / app.scale;
                let y = ((l.0 >> 16) as i32 & 0xFFFF) as i16 as f32 / app.scale;
                app.liquid_poke(x, y);
                // Any click skips the first-run welcome greeting.
                if app.welcome_active {
                    app.dismiss_welcome();
                    return LRESULT(0);
                }
                // The download card's folder button stays live while the pill
                // is collapsed; everything else opens the island.
                if app.t < 0.5 {
                    if matches!(app.hit_at(x, y), Some(app::Hit::ToastOpenFolder)) {
                        app.open_download_folder();
                        app.leave_at = None;
                        return LRESULT(0);
                    }
                    app.set_expanded(true);
                    return LRESULT(0);
                }
                if let Some(h) = app.hit_at(x, y) {
                    if app.begin_text_press(h, x, y) {
                        app.toggle_pressed(h);
                        // Keep the drag/selection even if the pointer leaves
                        // the field before the button is released.
                        SetCapture(hwnd);
                        activate_input(hwnd);
                        return LRESULT(0);
                    }
                    if app.begin_chat_select(h, x, y) {
                        SetCapture(hwnd);
                        activate_input(hwnd);
                        return LRESULT(0);
                    }
                    // "Перетащить все" is a real OLE drag of the whole shelf.
                    if h == app::Hit::FileDragAll {
                        if !app.files.is_empty() {
                            SetCapture(hwnd);
                            let files = app.files.clone();
                            drag::drag_files(hwnd, &files);
                            app.press = None;
                            app.on_leave();
                        }
                        return LRESULT(0);
                    }
                    app.toggle_pressed(h);
                    if app.begin_chat_drag(h, y) {
                        SetCapture(hwnd);
                    }
                    if app.begin_mixer_drag(h, y) {
                        SetCapture(hwnd);
                    }
                    if app.begin_brightness_drag(h, x) {
                        SetCapture(hwnd);
                    }
                    if let app::Hit::FileRow(i) = h {
                        app.file_drag = Some((i, x, y));
                        // Keep receiving moves even if the pointer leaves the pill
                        // before the drag threshold is crossed.
                        SetCapture(hwnd);
                    }
                }
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                let x = (l.0 as i32 & 0xFFFF) as i16 as f32 / app.scale;
                let y = ((l.0 >> 16) as i32 & 0xFFFF) as i16 as f32 / app.scale;
                let was = app.timer_input_focused;
                let was_note = app.note_focused;
                let was_chat = app.chat_focused;
                let was_ai = app.ai_focus.is_some();
                let was_weather = app.weather_focused;
                app.release(x, y);
                // Release after the click is handled: WM_CAPTURECHANGED clears
                // the pending file press and would otherwise swallow the click.
                if GetCapture() == hwnd {
                    let _ = ReleaseCapture();
                }
                if app.timer_input_focused && !was {
                    activate_input(hwnd);
                } else if app.note_focused && !was_note {
                    activate_input(hwnd);
                } else if app.chat_focused && !was_chat {
                    activate_input(hwnd);
                } else if app.ai_focus.is_some() && !was_ai {
                    activate_input(hwnd);
                } else if app.weather_focused && !was_weather {
                    activate_input(hwnd);
                } else if (was && !app.timer_input_focused)
                    || (was_note && !app.note_focused)
                    || (was_chat && !app.chat_focused)
                    || (was_ai && app.ai_focus.is_none())
                    || (was_weather && !app.weather_focused)
                {
                    release_input(hwnd, false);
                }
                return LRESULT(0);
            }
            WM_CAPTURECHANGED => {
                // Capture lost before the button came up; never start a stale drag
                // or turn a later unrelated release into a file click.
                if matches!(app.press, Some(app::Hit::FileRow(_))) {
                    app.press = None;
                }
                if matches!(app.press, Some(app::Hit::MixerSlider(_))) {
                    app.press = None;
                }
                if matches!(app.press, Some(app::Hit::Brightness(_))) {
                    app.press = None;
                }
                if matches!(app.press, Some(app::Hit::ChatText(_))) {
                    app.press = None;
                }
                app.chat_selecting = false;
                app.scroll_drag = None;
                app.file_drag = None;
                return LRESULT(0);
            }
            WM_MOUSEWHEEL => {
                let delta = ((w.0 >> 16) & 0xFFFF) as i16 as i32;
                app.on_wheel(delta);
                return LRESULT(0);
            }
            WM_CLIPBOARDUPDATE => {
                // Restoring an old screenshot from the history sets this flag;
                // never capture our own write as a brand-new screenshot.
                if std::mem::take(&mut app.clip_ignore_image) {
                    return LRESULT(0);
                }
                let text = system::read_clipboard_text(hwnd);
                if text.as_deref().map(|t| !t.is_empty()).unwrap_or(false) {
                    app.on_clipboard_text(text);
                } else if let Some(image) = system::save_clipboard_image(hwnd) {
                    app.on_clipboard_image(Some(image));
                }
                return LRESULT(0);
            }
            WM_DROPFILES => {
                let hdrop = HDROP(w.0 as *mut c_void);
                let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
                let mut paths = Vec::new();
                for i in 0..count {
                    let mut buf = [0u16; 1024];
                    let len = DragQueryFileW(hdrop, i, Some(&mut buf));
                    if len > 0 {
                        paths.push(String::from_utf16_lossy(&buf[..len as usize]));
                    }
                }
                DragFinish(hdrop);
                app.on_drop(paths);
                return LRESULT(0);
            }
            WM_DPICHANGED => {
                return LRESULT(0);
            }
            WM_TRAY => {
                let event = (l.0 & 0xFFFF) as u32;
                if event == WM_RBUTTONUP || event == WM_LBUTTONUP {
                    tray_menu(hwnd, event == WM_LBUTTONUP);
                }
                return LRESULT(0);
            }
            WM_REPLAY_WELCOME => {
                app.hide_target = false;
                app.start_welcome();
                app.dirty = true;
                return LRESULT(0);
            }
            WM_HOTKEY => {
                if w.0 as i32 == HOTKEY_QUICK {
                    quick::open(app);
                }
                return LRESULT(0);
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, w, l)
}

unsafe fn tray_menu(hwnd: HWND, left_click: bool) {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if left_click {
        toggle_window(hwnd);
        return;
    }
    let Ok(menu) = CreatePopupMenu() else { return };
    let _ = AppendMenuW(menu, MF_STRING, 1, w!("Открыть / скрыть"));
    let _ = AppendMenuW(menu, MF_STRING, 3, w!("Настройки"));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, w!(""));
    let _ = AppendMenuW(menu, MF_STRING, 2, w!("Выход"));
    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let _ = SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, None).0;
    let _ = DestroyMenu(menu);
    match cmd {
        1 => toggle_window(hwnd),
        3 => {
            if !ptr.is_null() {
                (*ptr).request_settings(app::SettingsSection::General);
            }
        }
        2 => {
            if !ptr.is_null() {
                (*ptr).quit = true;
            }
            PostQuitMessage(0);
        }
        _ => {}
    }
}

unsafe fn toggle_window(hwnd: HWND) {
    if IsWindowVisible(hwnd).as_bool() {
        let _ = ShowWindow(hwnd, SW_HIDE);
    } else {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
}

unsafe fn add_tray(hwnd: HWND, icon: HICON) {
    let mut nid: NOTIFYICONDATAW = zeroed();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY;
    nid.hIcon = icon;
    let tip: Vec<u16> = "MellowBar".encode_utf16().collect();
    for (i, c) in tip.iter().take(127).enumerate() {
        nid.szTip[i] = *c;
    }
    let _ = Shell_NotifyIconW(NIM_ADD, &nid);
}

/// Show a native tray notification (also ends up in the Action Center), so the
/// timer still notifies the user when the island itself is hidden in a game.
unsafe fn tray_balloon(hwnd: HWND, title: &str, text: &str) {
    fn copy_wide(dst: &mut [u16], s: &str) {
        let mut i = 0;
        for ch in s.encode_utf16() {
            if i + 1 >= dst.len() {
                break;
            }
            dst[i] = ch;
            i += 1;
        }
        dst[i] = 0;
    }
    let mut nid: NOTIFYICONDATAW = zeroed();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_INFO;
    nid.dwInfoFlags = NIIF_INFO;
    copy_wide(&mut nid.szInfoTitle, title);
    copy_wide(&mut nid.szInfo, text);
    let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
}

fn main() {
    std::panic::set_hook(Box::new(|info| {
        render::log(&format!("PANIC: {info}"));
    }));
    let args: Vec<String> = std::env::args().collect();
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // OLE drag-and-drop needs OLE (not just COM) on the UI thread.
        if windows::Win32::System::Ole::OleInitialize(None).is_err() {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            );
        }
    }

    let snapshot = args.iter().any(|a| a == "--snapshot");
    // Restart helper spawned by the updater: wait for the old build to exit,
    // then launch the freshly placed exe and disappear.
    if let Some(pos) = args.iter().position(|a| a == "--update-wait") {
        let pid = args
            .get(pos + 1)
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        if let Some(target) = args.get(pos + 2) {
            update::wait_for_pid(pid);
            std::thread::sleep(Duration::from_millis(400));
            let _ = std::process::Command::new(target).spawn();
        }
        return;
    }
    update::cleanup();
    if args.iter().any(|a| a == "--chime") {
        system::play_notification_sound();
        std::thread::sleep(Duration::from_millis(1600));
        return;
    }
    if args.iter().any(|a| a == "--mic-hold") {
        system::mic_hold(8);
        return;
    }
    if args.iter().any(|a| a == "--cam-hold") {
        system::cam_hold(8);
        return;
    }
    if args.iter().any(|a| a == "--media-probe") {
        let media = media::start();
        for _ in 0..12 {
            let s = media.shared.lock().unwrap().clone();
            let live = s.pos
                + if s.playing {
                    s.at.map(|at| at.elapsed().as_secs_f64()).unwrap_or(0.0)
                } else {
                    0.0
                };
            render::log(&format!(
                "media reported={:.2} anchor={:.2} live={:.2} len={:.1} playing={} title={}",
                s.reported, s.pos, live, s.len, s.playing, s.title
            ));
            std::thread::sleep(Duration::from_millis(700));
        }
        return;
    }
    if args.iter().any(|a| a == "--mixer-probe") {
        std::thread::sleep(Duration::from_millis(250));
        for _ in 0..3 {
            let master = system::master_volume();
            let apps = system::audio_sessions();
            render::log(&format!(
                "mixer master={:?} apps={:?}",
                master,
                apps.iter()
                    .map(|a| format!("{}:{}:{:.2}", a.pid, a.name, a.volume))
                    .collect::<Vec<_>>()
            ));
            std::thread::sleep(Duration::from_millis(700));
        }
        return;
    }
    if args.iter().any(|a| a == "--probe") {
        let mut meter = system::PeakMeter::new();
        let camera = system::CameraMonitor::new();
        std::thread::sleep(Duration::from_millis(400));
        for _ in 0..24 {
            let mic = system::microphone_in_use();
            let cam = camera.in_use();
            render::log(&format!(
                "probe peak={:.4} mic={} cam={} [{}]",
                meter.peak(),
                mic,
                cam,
                system::mic_debug()
            ));
            std::thread::sleep(Duration::from_millis(500));
        }
        return;
    }
    if snapshot {
        let dir = args
            .iter()
            .position(|a| a == "--snapshot")
            .and_then(|i| args.get(i + 1))
            .cloned()
            .unwrap_or_else(|| "snapshots".to_string());
        snapshots(&dir);
        return;
    }

    // The equalizer needs the real spectrum of the output mix; a single peak
    // value makes all bars rise together like a volume bar.
    spectrum::start();

    unsafe {
        // single instance
        let _mutex = CreateMutexW(None, true, w!("Local\\MellowBar_v1"));
        if windows::Win32::Foundation::GetLastError() == windows::Win32::Foundation::ERROR_ALREADY_EXISTS {
            if let Ok(hwnd) = FindWindowW(w!("MellowBarWindow"), PCWSTR::null()) {
                let _ = PostMessageW(hwnd, WM_REPLAY_WELCOME, WPARAM(0), LPARAM(0));
            }
            return;
        }

        let dpi = GetDpiForSystem();
        // The user-facing interface scale multiplies the system DPI: the whole
        // island (text, icons, spacing) grows together, so nothing is clipped.
        let boot = system::load_settings();
        let ui_pct = boot.ui_scale.clamp(80, 200) as f32 / 100.0;
        let mut scale = dpi as f32 / 96.0 * ui_pct;
        // Start with the window wide enough for the saved panel width.
        let boot_panel_w = app::PANEL_W * (boot.width.clamp(100, 160) as f32 / 100.0);
        let mut win_w_now = WIN_W.max(boot_panel_w + 40.0);
        let win_w = (win_w_now * scale).round() as i32;
        let win_h = (WIN_H_MAX * scale).round() as i32;
        let screen_w = GetSystemMetrics(SM_CXSCREEN);
        let mut win_x = (screen_w - win_w) / 2;
        let win_y = 0;

        let hmodule = GetModuleHandleW(None).unwrap();
        let hinstance = HINSTANCE(hmodule.0);
        let class_name = w!("MellowBarWindow");
        // Icons: the embedded multi-size resource gives Windows a crisp bitmap
        // for every slot — tray and title bar use the small one, the window
        // class / taskbar / Alt+Tab use the large one.
        let app_icon =
            appicon::create().unwrap_or_else(|| LoadIconW(None, IDI_APPLICATION).unwrap_or_default());
        let app_icon_big = appicon::create_large().unwrap_or(app_icon);
        quick::set_icons(app_icon_big, app_icon);

        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: app_icon_big,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH(std::ptr::null_mut()),
            lpszMenuName: PCWSTR::null(),
            lpszClassName: class_name,
            hIconSm: app_icon,
        };
        RegisterClassExW(&wc);

        let hwnd = match CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name,
            w!("MellowBar"),
            WS_POPUP,
            win_x,
            win_y,
            win_w,
            win_h,
            None,
            None,
            hinstance,
            None,
        ) {
            Ok(h) => h,
            Err(_) => return,
        };

        let mut app = Box::new(App::new(scale));
        app.hwnd = hwnd;
        APP_PTR = Box::into_raw(app);
        let app = &mut *APP_PTR;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, APP_PTR as isize);

        {
            let text = system::read_clipboard_text(hwnd);
            app.seed_clipboard(text);
        }

        let _ = AddClipboardFormatListener(hwnd);
        DragAcceptFiles(hwnd, true);
        add_tray(hwnd, app_icon);

        let mut renderer = match Renderer::new(app::WIN_W_MAX + app::MIXER_W, WIN_H_MAX, scale) {
            Ok(r) => r,
            Err(_) => {
                let _ = DestroyWindow(hwnd);
                return;
            }
        };

        // first frame
        renderer.begin();
        ui::draw(&mut renderer, app);
        renderer.end();
        renderer.present_size(hwnd, app.window_w(), app.window_h());
        // `present_size` may have grown the window to the saved panel width;
        // keep the island centred on the screen.
        if (app.win_w() - win_w_now).abs() > 0.5 {
            win_w_now = app.win_w();
            let wpx = (win_w_now * scale).round() as i32;
            win_x = (screen_w - wpx) / 2;
            let _ = SetWindowPos(
                hwnd,
                HWND(std::ptr::null_mut()),
                win_x,
                win_y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);

        let mut msg = MSG::default();
        // Blurred-transparency state: whether the island is currently hidden
        // from screen capture, whether that worked, and when to refresh the
        // backdrop.
        let mut backdrop_excl = false;
        let mut backdrop_ok = true;
        let mut next_backdrop = Instant::now();
        // DXGI desktop duplication is the fast path (GPU frame, ~0.25 ms);
        // GDI capture stays as a fallback if duplication is unavailable.
        let mut duplicator: Option<dup::DesktopDuplicator> = None;
        let mut dup_retry = Instant::now();
        let mut cap_buf: Vec<u8> = Vec::new();
        // Keep the global quick-launch hotkey in sync with the settings.
        let mut hotkey_applied: (bool, String) = (false, String::new());
        'outer: loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    break 'outer;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            app.tick();
            if app.quit {
                break;
            }
            // The gear and the AI shortcut only raise a request; the detached
            // window itself lives outside the island and is driven here.
            if let Some(section) = app.settings_request.take() {
                settings_ui::request(app, section, app_icon_big, app_icon);
            }
            settings_ui::tick(app);
            quick::tick(app);
            if hotkey_applied.0 != app.settings.quick_launcher
                || hotkey_applied.1 != app.settings.quick_hotkey
            {
                let _ = UnregisterHotKey(hwnd, HOTKEY_QUICK);
                if app.settings.quick_launcher {
                    if let Some((mods, vk)) = quick::parse_hotkey(&app.settings.quick_hotkey) {
                        if RegisterHotKey(
                            hwnd,
                            HOTKEY_QUICK,
                            HOT_KEY_MODIFIERS(mods | 0x4000),
                            vk,
                        )
                        .is_err()
                        {
                            render::log(&format!(
                                "hotkey failed: {}",
                                app.settings.quick_hotkey
                            ));
                        }
                    }
                }
                hotkey_applied = (
                    app.settings.quick_launcher,
                    app.settings.quick_hotkey.clone(),
                );
            }
            // The interface-scale slider rewrites `app.scale`. Rebuild the
            // render surface once and keep the island centred at the top.
            if (app.scale - scale).abs() > 0.0005 {
                scale = app.scale;
                if let Ok(fresh) = Renderer::new(app::WIN_W_MAX + app::MIXER_W, WIN_H_MAX, scale) {
                    renderer = fresh;
                }
                let new_w = (win_w_now * scale).round() as i32;
                win_x = (screen_w - new_w) / 2;
                let _ = SetWindowPos(
                    hwnd,
                    HWND(std::ptr::null_mut()),
                    win_x,
                    win_y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
                app.dirty = true;
            }
            // The width slider widens the panel; the layered window follows, so
            // recentre it around the panel without touching the scale.
            if (app.win_w() - win_w_now).abs() > 0.5 {
                win_w_now = app.win_w();
                let wpx = (win_w_now * scale).round() as i32;
                win_x = (screen_w - wpx) / 2;
                let _ = SetWindowPos(
                    hwnd,
                    HWND(std::ptr::null_mut()),
                    win_x,
                    win_y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
                app.dirty = true;
            }
            // Blurred transparency: exclude the island from screen capture so
            // the copy below it is the desktop itself, then refresh the blurred
            // backdrop a few times per second. At 100 % opacity the island is
            // solid, nothing is captured and it appears in screenshots as usual.
            let want_backdrop = app.settings.island_blur
                && app.settings.skin == IslandSkin::Static
                && app.settings.opacity < 100;
            if want_backdrop != backdrop_excl {
                let aff = if want_backdrop {
                    WDA_EXCLUDEFROMCAPTURE
                } else {
                    WDA_NONE
                };
                backdrop_ok = SetWindowDisplayAffinity(hwnd, aff).is_ok();
                backdrop_excl = want_backdrop;
                renderer.clear_backdrop();
                if !want_backdrop {
                    duplicator = None;
                } else if let Some(d) = duplicator.as_mut() {
                    // Drop any frame composed before the exclusion applied.
                    d.drain();
                }
                app.dirty = true;
                if want_backdrop && !backdrop_ok {
                    render::log("backdrop: capture exclusion unavailable");
                }
            }
            if want_backdrop && backdrop_ok && !app.hidden && Instant::now() >= next_backdrop {
                // Video-rate frosted glass. With DXGI duplication the poll is
                // cheap and only produces work when the desktop actually
                // changed; the GDI fallback is rate-limited so it cannot peg
                // the main loop.
                let started = Instant::now();
                if duplicator.is_none() && Instant::now() >= dup_retry {
                    duplicator = dup::DesktopDuplicator::new_at(screen_w / 2, 100);
                    if duplicator.is_none() {
                        dup_retry = Instant::now() + Duration::from_millis(800);
                    } else if backdrop_excl {
                        duplicator.as_mut().unwrap().drain();
                    }
                }
                let changed = refresh_backdrop(
                    &mut renderer,
                    app,
                    win_x,
                    win_y,
                    &mut duplicator,
                    &mut cap_buf,
                    &mut dup_retry,
                );
                if changed {
                    app.dirty = true;
                }
                let period = if app.dialog_open {
                    32
                } else if duplicator.is_some() {
                    16
                } else {
                    40
                };
                next_backdrop = started + Duration::from_millis(period);
            }
            // Keep the jelly aware of the cursor even while it hovers just
            // outside the opaque pixels (where Windows sends us no messages).
            if !app.hidden {
                let mut pt = POINT::default();
                if GetCursorPos(&mut pt).is_ok() {
                    let mx = (pt.x - win_x) as f32 / scale;
                    let my = (pt.y - win_y) as f32 / scale;
                    app.set_pointer(mx, my);
                }
            }
            // Open dropped files here, outside the wndproc and after any mouse
            // capture was released. ShellExecuteW may activate another app and
            // send us focus/capture messages; doing that re-entrantly from a
            // click handler was the likely cause of the photo-viewer crash.
            if let Some(path) = app.pending_reveal.take() {
                render::log(&format!("reveal: {path}"));
                system::reveal_path(&path);
            }
            if let Some(path) = app.pending_open.take() {
                render::log(&format!("open: {path}"));
                system::open_path(&path);
            }
            if let Some((title, text)) = app.pending_notification.take() {
                // If the island is visible the in-place toast is enough; only
                // fall back to a shell notification while it is hidden.
                if app.hidden || app.hide_target {
                    tray_balloon(hwnd, &title, &text);
                }
            }

            // hide while a fullscreen app is in front or a selected app is active:
            // fade the island out first, and only take the window off screen
            // once it has become fully transparent
            let want_hidden =
                (app.settings.hide_in_games && system::foreground_fullscreen(hwnd))
                    || app.hide_for_app;
            if want_hidden != app.hide_target {
                app.hide_target = want_hidden;
                app.dirty = true;
            }
            if app.hidden && !app.hide_target {
                // Bring the window back with a transparent frame already drawn,
                // otherwise the last opaque frame flashes for one tick.
                app.hidden = false;
                app.fade = 0.0;
                app.dirty = true;
                renderer.begin();
                ui::draw(&mut renderer, app);
                renderer.end();
                renderer.present_faded_size(hwnd, app.window_w(), app.window_h(), 0.0);
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
            if !app.hidden && app.hide_target && app.fade <= 0.0005 {
                let _ = ShowWindow(hwnd, SW_HIDE);
                app.hidden = true;
            }

            // collapse when the cursor really leaves the island
            if app.expanded {
                let mut pt = POINT::default();
                if GetCursorPos(&mut pt).is_ok() {
                    let (px, py, pw, ph, _) = app.panel_geom();
                    let mx = (pt.x - win_x) as f32 / scale;
                    let my = (pt.y - win_y) as f32 / scale;
                    let right = px + pw + app.mixer_extra();
                    let inside = mx > px - 6.0 && mx < right + 6.0 && my > py - 8.0 && my < py + ph + 10.0;
                    if !inside {
                        app.mouse_in = false;
                        if app.leave_at.is_none() {
                            app.leave_at = Some(
                                Instant::now()
                                    + Duration::from_millis(app.settings.close_delay_ms as u64),
                            );
                        }
                    }
                }
            }

            if app.hidden {
                std::thread::sleep(Duration::from_millis(6));
                continue;
            }

            if app.dirty {
                app.dirty = false;
                renderer.begin();
                ui::draw(&mut renderer, app);
                renderer.end();
                renderer.present_faded_size(hwnd, app.window_w(), app.window_h(), app.fade);
            } else {
                // Sleep until the next backdrop poll when frosted glass is
                // live, otherwise a short idle poll.
                let mut nap = Duration::from_millis(3);
                if want_backdrop && backdrop_ok && !app.hidden {
                    let until = next_backdrop.saturating_duration_since(Instant::now());
                    nap = until.min(Duration::from_millis(3));
                }
                if let Some(hint) = settings_ui::wake_hint() {
                    nap = nap.min(hint).min(Duration::from_millis(3));
                }
                if !nap.is_zero() {
                    std::thread::sleep(nap);
                }
            }
        }

        let _ = UnregisterHotKey(hwnd, HOTKEY_QUICK);
        let _ = RemoveClipboardFormatListener(hwnd);
        let mut nid: NOTIFYICONDATAW = zeroed();
        nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        settings_ui::destroy();
        quick::destroy();
        let _ = DestroyWindow(hwnd);
        drop(Box::from_raw(APP_PTR));
        let _ = DestroyIcon(app_icon);
        if app_icon_big != app_icon {
            let _ = DestroyIcon(app_icon_big);
        }
    }
}

/// Minimal uncompressed 24-bit BMP, used to exercise cover-colour extraction in
/// snapshots without shipping external art.
fn solid_bmp(rgb: u32) -> Vec<u8> {
    let w = 16u32;
    let h = 16u32;
    let row = (w * 3 + 3) & !3;
    let size = 54 + row * h;
    let mut v = Vec::with_capacity(size as usize);
    v.extend_from_slice(b"BM");
    v.extend_from_slice(&size.to_le_bytes());
    v.extend_from_slice(&0u32.to_le_bytes());
    v.extend_from_slice(&54u32.to_le_bytes());
    v.extend_from_slice(&40u32.to_le_bytes());
    v.extend_from_slice(&(w as i32).to_le_bytes());
    v.extend_from_slice(&(h as i32).to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&24u16.to_le_bytes());
    v.extend_from_slice(&0u32.to_le_bytes());
    v.extend_from_slice(&(row * h).to_le_bytes());
    v.extend_from_slice(&0u32.to_le_bytes());
    v.extend_from_slice(&0u32.to_le_bytes());
    v.extend_from_slice(&0u32.to_le_bytes());
    v.extend_from_slice(&0u32.to_le_bytes());
    let b = (rgb & 0xFF) as u8;
    let g = ((rgb >> 8) & 0xFF) as u8;
    let r = ((rgb >> 16) & 0xFF) as u8;
    for _ in 0..h {
        for _ in 0..w {
            v.push(b);
            v.push(g);
            v.push(r);
        }
        for _ in (w * 3)..row {
            v.push(0);
        }
    }
    v
}

/// Device-pixel rectangle of the island body plus the mixer card, and the panel
/// origin in logical units. Shared by the live window and the snapshots.
fn backdrop_rect(app: &App, scale: f32) -> (f32, f32, u32, u32) {
    let (px, py, pw, ph, _) = app.panel_geom();
    let mix = app.mixer_extra() * app.t.clamp(0.0, 1.0);
    let w = ((pw + mix) * scale).round().max(1.0) as u32;
    let h = (ph * scale).round().max(1.0) as u32;
    (px, py, w, h)
}

/// The blurred copy is soft by nature, so it is captured at roughly a third of
/// the device resolution and stretched back by Direct2D. That keeps the
/// downscale, the blur and the upload cheap even on high-DPI screens.
const BACKDROP_FACTOR: f32 = 0.34;

/// Blur radius of the backdrop in logical points. Large enough that text and
/// windows behind the island turn into colour, not shapes.
const BACKDROP_BLUR: f32 = 18.0;

/// Capture the desktop under the island, blur it and hand it to the renderer.
/// Returns true only when a new backdrop was produced, so an unchanged desktop
/// does not trigger a needless redraw.
fn refresh_backdrop(
    r: &mut Renderer,
    app: &App,
    win_x: i32,
    win_y: i32,
    duplicator: &mut Option<dup::DesktopDuplicator>,
    buf: &mut Vec<u8>,
    dup_retry: &mut Instant,
) -> bool {
    let scale = r.scale();
    let (px, py, w, h) = backdrop_rect(app, scale);
    if w < 8 || h < 8 {
        return false;
    }
    let cw = ((w as f32 * BACKDROP_FACTOR).round() as u32).max(8);
    let ch = ((h as f32 * BACKDROP_FACTOR).round() as u32).max(8);
    let sx = win_x + (px * scale).round() as i32;
    let sy = win_y + (py * scale).round() as i32;
    let sigma = BACKDROP_BLUR * scale * BACKDROP_FACTOR;

    if let Some(d) = duplicator.as_mut() {
        match d.capture_scaled(sx, sy, w, h, cw, ch, buf) {
            dup::Capture::Frame => {
                let img = backdrop::blur(buf, cw as usize * 4, cw as usize, ch as usize, sigma);
                r.set_backdrop(&img, cw, ch);
                return true;
            }
            dup::Capture::NoChange => return false,
            dup::Capture::Lost => {
                *duplicator = None;
                *dup_retry = Instant::now() + Duration::from_millis(600);
            }
        }
    }

    // GDI fallback: works everywhere but blocks for several milliseconds per
    // call, so the caller polls it at a lower rate.
    let Some((src, stride)) = r.capture_scaled(sx, sy, w, h, cw, ch) else {
        return false;
    };
    let img = backdrop::blur(src, stride, cw as usize, ch as usize, sigma);
    r.set_backdrop(&img, cw, ch);
    true
}

/// The same blurred backdrop over a synthetic desktop, for the documentation
/// snapshots (a real capture would show the wallpaper of whoever builds them).
fn demo_backdrop(r: &mut Renderer, app: &App) {
    let scale = r.scale();
    let (_, _, w, h) = backdrop_rect(app, scale);
    if w < 8 || h < 8 {
        return;
    }
    let cw = ((w as f32 * BACKDROP_FACTOR).round() as u32).max(8);
    let ch = ((h as f32 * BACKDROP_FACTOR).round() as u32).max(8);
    let src = backdrop::demo_desktop(cw as usize, ch as usize);
    let sigma = BACKDROP_BLUR * scale * BACKDROP_FACTOR;
    let img = backdrop::blur(&src, cw as usize * 4, cw as usize, ch as usize, sigma);
    r.set_backdrop(&img, cw, ch);
}

fn snapshots(dir: &str) {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let _ = std::fs::create_dir_all(dir);
    let scale = 2.0;
    let mut app = App::new(scale);
    app.mock();
    // Snapshots must be deterministic even on a fresh profile.
    app.welcome_active = false;
    app.welcome_t = 0.0;
    app.settings.welcome_seen = true;
    // Ignore the live profile's "hide idle dots" preference so the privacy-dot
    // scenes are always meaningful.
    app.settings.hide_idle_dots = false;
    // Snapshots stay at the classic width so the docs keep their framing.
    app.settings.width = 100;
    // Holiday decoration is opt-in for snapshots; only the dedicated scenes
    // below switch it on.
    app.settings.new_year_snow = false;
    app.settings.new_year_garland = false;
    // The detached settings window gets its own tall pages.
    settings_ui::snapshots(dir, &mut app);
    let mut r = match Renderer::new(WIN_W, WIN_H, scale) {
        Ok(r) => r,
        Err(_) => return,
    };
    // A second, tall canvas for the full-height settings page.
    let mut rtall = match Renderer::new(WIN_W, app::WIN_H_MAX, scale) {
        Ok(r) => r,
        Err(_) => return,
    };
    // Wide canvas for the mixer, which sits to the right of the island.
    let mut rwide = match Renderer::new(WIN_W + app::MIXER_W, app::WIN_H_MAX, scale) {
        Ok(r) => r,
        Err(_) => return,
    };

    let render = |r: &mut Renderer, app: &mut App, name: &str| {
        r.begin();
        ui::draw(r, app);
        r.end();
        let path = format!("{}\\{}.png", dir, name);
        r.save_png(&path, Some(Color::rgb(0x1B1B1D)));
    };

    // first-run greeting on the island itself, then a crossfade into the
    // regular clock/icons/equalizer
    app.welcome_active = true;
    app.welcome_t = 1.1;
    app.settings.nickname = "fenamental".to_string();
    app.t = 0.0;
    app.c = 0.0;
    app.expanded = false;
    app.welcome_t = 0.22;
    render(&mut r, &mut app, "welcome_in");
    app.welcome_t = 1.1;
    render(&mut r, &mut app, "welcome");
    app.welcome_t = 2.60;
    render(&mut r, &mut app, "welcome_reveal");
    app.welcome_t = 3.55;
    render(&mut r, &mut app, "welcome_outro");
    app.welcome_active = false;
    app.welcome_t = 0.0;
    app.settings.nickname = "User".to_string();

    // collapsed idle (microphone only)
    app.t = 0.0;
    app.c = 0.0;
    app.toast_a = 0.0;
    app.expanded = false;
    app.snap.has = false;
    app.pill_w = app::PILL_W;
    app.privacy = (true, false);
    app.settings.clock_in_island = false;
    render(&mut r, &mut app, "collapsed_idle");

    // clock in the empty island
    app.settings.clock_in_island = true;
    app.privacy = (false, false);
    app.pill_w = app.pill_target_w();
    render(&mut r, &mut app, "collapsed_clock");
    app.privacy = (true, true);
    app.pill_w = app.pill_target_w();
    render(&mut r, &mut app, "collapsed_clock_dots");
    app.battery = Some(system::BatteryStatus {
        percent: 87,
        charging: false,
    });
    app.settings.battery_in_island = true;
    app.pill_w = app.pill_target_w();
    render(&mut r, &mut app, "collapsed_clock_battery");
    app.settings.battery_in_island = false;
    app.battery = None;

    app.snap.has = true;
    app.snap.playing = true;
    app.pill_w = app.pill_target_w();
    app.eq = [
        4.0, 10.0, 13.0, 11.5, 9.0, 5.0,
    ];
    app.privacy = (true, true);
    render(&mut r, &mut app, "collapsed_music");

    // paused playback: the collapsed island drops the cover and equalizer and
    // shows only the clock until sound really starts again
    app.snap.playing = false;
    app.eq = [
        3.0, 3.6, 2.8, 4.0, 3.2, 2.8,
    ];
    app.pill_w = app.pill_target_w();
    render(&mut r, &mut app, "collapsed_music_idle");
    app.snap.playing = true;
    app.eq = [
        4.0, 10.0, 13.0, 11.5, 9.0, 5.0,
    ];
    app.pill_w = app.pill_target_w();

    // reference layout: clock centred, mic dot just left of the equalizer,
    // equalizer at the right edge
    app.privacy = (true, false);
    app.mic_app = Some("Obs64".into());
    app.pill_w = app.pill_target_w();
    render(&mut r, &mut app, "collapsed_music_mic");
    app.mic_app = None;
    app.privacy = (false, true);
    app.pill_w = app.pill_target_w();
    render(&mut r, &mut app, "collapsed_music_cam");
    app.privacy = (true, true);
    app.pill_w = app.pill_target_w();

    // privacy dots hidden while the island is idle, and they must not pop in
    // when the pointer merely hovers over it
    app.settings.hide_idle_dots = true;
    app.snap.has = false;
    app.mouse_in = false;
    app.pill_w = app.pill_target_w();
    render(&mut r, &mut app, "collapsed_idle_dots_hidden");
    app.mouse_in = true;
    app.pill_w = app.pill_target_w();
    render(&mut r, &mut app, "collapsed_idle_dots_hover");
    app.settings.hide_idle_dots = false;
    app.mouse_in = false;
    app.snap.has = true;
    app.snap.playing = true;
    app.pill_w = app.pill_target_w();

    // without the clock the pill keeps its previous compact media layout
    app.settings.clock_in_island = false;
    app.pill_w = app::PILL_MEDIA_W;
    render(&mut r, &mut app, "collapsed_music_no_clock");
    app.settings.clock_in_island = true;
    app.pill_w = app.pill_target_w();

    // hide-in-game fade: the same frame at reduced global opacity
    for (name, a) in [("collapsed_music_fade50", 0.5f32), ("collapsed_music_fade20", 0.2f32)] {
        r.begin();
        ui::draw(&mut r, &mut app);
        r.end();
        r.apply_fade(a);
        let path = format!("{}\\{}.png", dir, name);
        r.save_png(&path, Some(Color::rgb(0x1B1B1D)));
    }

    // notch shape hugging the top edge
    app.set_shape_now(IslandShape::Notch);
    render(&mut r, &mut app, "collapsed_music_notch");
    app.set_shape_now(IslandShape::Capsule);

    // jelly skin: body ripples and leans while the content stays intact
    app.set_skin_now(IslandSkin::Liquid);
    let (lpx, lpy, lpw, lph, _) = app.panel_geom();
    app.pointer = Some((lpx + lpw + 7.0, lpy + lph * 0.45));
    app.liquid.energy = 0.95;
    app.liquid.phase = 1.4;
    app.liquid.tilt = 0.03;
    app.liquid.lean_x = 1.8;
    app.liquid.pull = 0.9;
    render(&mut r, &mut app, "collapsed_music_liquid");
    // notch + jelly: the square top edge also ripples
    app.set_shape_now(IslandShape::Notch);
    let (npx, npy, npw, nph, _) = app.panel_geom();
    app.pointer = Some((npx + npw * 0.5, npy + nph + 6.0));
    app.liquid.energy = 0.85;
    app.liquid.phase = 0.9;
    app.liquid.tilt = 0.02;
    app.liquid.lean_y = 1.4;
    app.liquid.squash = 0.04;
    app.liquid.stretch = -0.03;
    app.liquid.pull = 1.1;
    render(&mut r, &mut app, "collapsed_music_notch_liquid");
    app.liquid.squash = 0.0;
    app.liquid.stretch = 0.0;
    app.liquid.lean_y = 0.0;
    app.set_shape_now(IslandShape::Capsule);
    app.set_skin_now(IslandSkin::Static);
    app.pointer = None;
    app.liquid.energy = 0.0;
    app.liquid.poke = 0.0;
    app.liquid.squash = 0.0;
    app.liquid.tilt = 0.0;
    app.liquid.lean_x = 0.0;
    app.liquid.pull = 0.0;

    // light theme pill (fallback equalizer colour is near-black there, which is
    // normally eased in by `App::tick`; snapshots render a single frame)
    app.eq_h = 0.0;
    app.eq_s = 0.0;
    app.eq_v = 0.08;
    app.settings.theme = IslandTheme::Light;
    render(&mut r, &mut app, "collapsed_music_light");
    app.settings.theme = IslandTheme::Dark;

    // cover-tinted equalizer (synthetic solid covers)
    app.snap.thumb = Some(solid_bmp(0x8B5CF6));
    app.snap.thumb_key = "snap-purple".into();
    r.begin();
    ui::draw(&mut r, &mut app);
    r.end();
    app.eq_h = app.eq_target.0;
    app.eq_s = app.eq_target.1;
    app.eq_v = app.eq_target.2;
    render(&mut r, &mut app, "collapsed_music_purple");

    app.snap.thumb = Some(solid_bmp(0x2ECC71));
    app.snap.thumb_key = "snap-green".into();
    r.begin();
    ui::draw(&mut r, &mut app);
    r.end();
    app.eq_h = app.eq_target.0;
    app.eq_s = app.eq_target.1;
    app.eq_v = app.eq_target.2;
    render(&mut r, &mut app, "collapsed_music_green");

    app.snap.thumb = None;
    app.snap.thumb_key.clear();
    app.eq_h = 0.0;
    app.eq_s = 0.0;
    app.eq_v = 1.0;
    app.eq_target = (0.0, 0.0, 1.0);

    app.privacy = (false, false);
    render(&mut r, &mut app, "collapsed_music_centered");
    app.privacy = (true, true);

    app.toast_a = 1.0;
    app.toast_sub.clear();
    app.toast_text = "Скопировано".into();
    render(&mut r, &mut app, "collapsed_copied");
    app.toast_text = "Таймер завершён".into();
    app.toast_sub = "Время вышло".into();
    render(&mut r, &mut app, "collapsed_timer_done");
    app.toast_text = "Постирать вещи".into();
    app.toast_sub = "23:00 · время вышло".into();
    render(&mut r, &mut app, "collapsed_timer_task");
    app.toast_kind = app::ToastKind::Check;
    app.toast_text = "Готово".into();
    app.toast_sub = "Нейросеть ответила".into();
    render(&mut r, &mut app, "collapsed_ai_done");
    app.toast_sub.clear();
    app.toast_kind = app::ToastKind::Keyboard;
    app.toast_text = "RU".into();
    render(&mut r, &mut app, "collapsed_keyboard");
    app.toast_kind = app::ToastKind::Download;
    app.toast_text = "Загружено".into();
    app.toast_sub = "Скриншот 2026-12-08.png · 2.4 МБ".into();
    app.toast_path = Some("C:\\Users\\User\\Downloads\\Скриншот 2026-12-08.png".into());
    render(&mut r, &mut app, "collapsed_download");
    app.toast_path = None;
    app.toast_kind = app::ToastKind::Update;
    app.toast_text = "Вышло обновление 1.1.0".into();
    app.toast_sub = "Нажмите, чтобы установить".into();
    render(&mut r, &mut app, "collapsed_update");
    app.toast_kind = app::ToastKind::Timer;
    app.toast_a = 0.0;

    app.expanded = true;
    app.t = 1.0;
    app.c = 1.0;

    app.tab = Tab::Music;
    app.panel_h = app::MUSIC_PANEL_H + app::MUSIC_DOCK_H;
    app.settings.dock = vec![
        "C:\\Windows\\explorer.exe".into(),
        "C:\\Windows\\System32\\notepad.exe".into(),
        "C:\\Windows\\System32\\mspaint.exe".into(),
        "C:\\Windows\\System32\\cmd.exe".into(),
        "C:\\Windows\\System32\\calc.exe".into(),
    ];
    app.settings.dock_enabled = true;
    render(&mut rtall, &mut app, "expanded_music");
    // Blurred transparency over a colourful stand-in for the desktop.
    app.settings.opacity = 78;
    demo_backdrop(&mut rtall, &app);
    render(&mut rtall, &mut app, "transparency_music");
    rtall.clear_backdrop();
    app.settings.opacity = 100;
    app.snap.playing = false;
    app.eq = [
        3.0, 3.6, 2.8, 4.0, 3.2, 2.8,
    ];
    render(&mut rtall, &mut app, "expanded_music_paused");
    app.snap.playing = true;
    app.eq = [
        4.0, 10.0, 13.0, 11.5, 9.0, 5.0,
    ];

    // Volume mixer: master output plus a few apps with active sessions.
    app.mixer_open = true;
    app.mixer_master = Some(0.62);
    app.mixer_apps = vec![
        system::AudioApp {
            pid: 4242,
            name: "spotify.exe".into(),
            volume: 0.78,
        },
        system::AudioApp {
            pid: 5150,
            name: "chrome.exe".into(),
            volume: 0.45,
        },
        system::AudioApp {
            pid: 6161,
            name: "discord.exe".into(),
            volume: 0.93,
        },
        system::AudioApp {
            pid: 7171,
            name: "obs64.exe".into(),
            volume: 0.31,
        },
    ];
    app.mixer_t = 1.0;
    app.hover = Some(app::Hit::MixerHover(app::MixerTarget::App(5150)));
    app.mixer_glow = vec![(app::MixerTarget::App(5150), 1.0)];
    render(&mut rwide, &mut app, "expanded_music_mixer");
    // Same frame with blurred transparency over a stand-in for the desktop.
    app.settings.opacity = 78;
    demo_backdrop(&mut rwide, &app);
    render(&mut rwide, &mut app, "transparency_mixer");
    rwide.clear_backdrop();
    app.settings.opacity = 100;
    app.mixer_t = 0.0;
    app.hover = None;
    app.mixer_glow.clear();
    app.mixer_open = false;
    app.mixer_apps.clear();
    app.mixer_master = None;

    // the same expanded player on the liquid skin
    app.set_skin_now(IslandSkin::Liquid);
    let (lpx, lpy, lpw, _, _) = app.panel_geom();
    app.pointer = Some((lpx + lpw * 0.62, lpy - 8.0));
    app.liquid.energy = 1.0;
    app.liquid.phase = 0.8;
    app.liquid.tilt = 0.025;
    app.liquid.lean_x = 1.4;
    app.liquid.pull = 0.7;
    render(&mut rtall, &mut app, "expanded_music_liquid");
    // clicks no longer dent the jelly, so there is nothing to preview for a
    // press: the body keeps its hover shape
    app.set_skin_now(IslandSkin::Static);
    app.pointer = None;
    app.liquid.energy = 0.0;
    app.liquid.poke = 0.0;
    app.liquid.squash = 0.0;
    app.liquid.tilt = 0.0;
    app.liquid.lean_x = 0.0;
    app.liquid.pull = 0.0;
    app.liquid.stretch = 0.0;
    app.liquid.held = false;

    app.tab = Tab::Timer;
    app.timer_end = None;
    app.panel_h = app::TIMER_PANEL_H;
    app.timer_input.clear();
    app.timer_input_focused = false;
    app.timer_input_error = false;
    render(&mut rtall, &mut app, "expanded_timer");

    app.timer_input_focused = true;
    render(&mut rtall, &mut app, "expanded_timer_focus");
    app.timer_input = "23:00 Постирать вещи".into();
    app.timer_edit = app::Sel::at(app.timer_input.chars().count());
    render(&mut rtall, &mut app, "expanded_timer_typed");
    app.timer_input = "25:99 что-то".into();
    app.timer_edit = app::Sel::at(app.timer_input.chars().count());
    app.timer_input_error = true;
    render(&mut rtall, &mut app, "expanded_timer_error");
    app.timer_input.clear();
    app.timer_edit = app::Sel::default();
    app.timer_input_focused = false;
    app.timer_input_error = false;

    app.timer_end = Some(Instant::now() + Duration::from_secs(299));
    app.timer_total = 300.0;
    render(&mut rtall, &mut app, "expanded_timer_active");
    app.timer_task = Some("Постирать вещи".into());
    app.timer_clock = Some((23, 0));
    app.timer_end = Some(Instant::now() + Duration::from_secs(42 * 60 + 17));
    app.timer_total = 42.0 * 60.0 + 17.0;
    render(&mut rtall, &mut app, "expanded_timer_task");
    app.timer_end = None;
    app.timer_task = None;
    app.timer_clock = None;
    app.panel_h = app::PANEL_H;

    app.tab = Tab::Notes;
    app.panel_h = app::NOTES_PANEL_H;
    app.note_sel = 0;
    app.note_scroll = 0.0;
    app.note_follow = false;
    app.note_focused = false;
    app.notes = vec![system::Note {
        id: 1,
        text: String::new(),
    }];
    render(&mut rtall, &mut app, "expanded_notes_empty");

    app.notes = vec![
        system::Note {
            id: 1,
            text: "Купить молоко, хлеб и что-нибудь к чаю.\nПозвонить в сервис до 18:00.".into(),
        },
        system::Note {
            id: 2,
            text: "Идеи для острова:\n— мягкое появление\n— тонкий эквалайзер\n— заметки с автосохранением".into(),
        },
        system::Note {
            id: 3,
            text: "Пароль от гостевого Wi-Fi: island-guest-2026".into(),
        },
    ];
    app.note_sel = 1;
    render(&mut rtall, &mut app, "expanded_notes");
    app.note_focused = true;
    app.note_edit = app::Sel::at(app.notes[1].text.chars().count());
    app.bars = 0.0;
    render(&mut rtall, &mut app, "expanded_notes_typing");
    app.note_focused = false;
    app.note_edit = app::Sel {
        caret: 38,
        anchor: 12,
    };
    render(&mut rtall, &mut app, "expanded_notes_select");
    app.note_edit = app::Sel::default();

    // a long note row: the strip auto-reveals the selected pill
    for i in 4..12 {
        app.notes.push(system::Note {
            id: i,
            text: format!("Заметка номер {i}: проверить список дел и покупок."),
        });
    }
    app.note_sel = 10;
    render(&mut rtall, &mut app, "expanded_notes_many");
    app.note_sel = 0;
    app.notes.truncate(3);
    app.notes.clear();
    app.panel_h = app::PANEL_H;

    app.tab = Tab::Clip;
    let clipt = SystemTime::now();
    app.clip_history.clear();
    app.clip_scroll = 0.0;
    render(&mut r, &mut app, "expanded_clip_empty");
    app.clip_history = vec![
        (
            "https://youtu.be/dQw4w9WgXcQ — новый трек уже в плеере, можно слушать".to_string(),
            clipt,
        ),
        (
            "SELECT * FROM users WHERE last_seen > now() - interval '7 days';".to_string(),
            clipt - Duration::from_secs(95),
        ),
        (
            "Design review notes: move the settings page down, keep the pill compact.".to_string(),
            clipt - Duration::from_secs(420),
        ),
        (
            "C:\\Users\\User\\Downloads\\track_final_master.wav".to_string(),
            clipt - Duration::from_secs(3900),
        ),
        (
            "npm run tauri build -- --bundles nsis".to_string(),
            clipt - Duration::from_secs(5400),
        ),
        (
            "Пароль от гостевого Wi-Fi: island-guest-2026".to_string(),
            clipt - Duration::from_secs(7600),
        ),
        (
            "const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));".to_string(),
            clipt - Duration::from_secs(9000),
        ),
        (
            "Встреча перенесена на 16:30, подключайтесь по той же ссылке.".to_string(),
            clipt - Duration::from_secs(14400),
        ),
        (
            "0f3a 9c11 44de 8b52 7a0e 1c93 5d46 e2af".to_string(),
            clipt - Duration::from_secs(28800),
        ),
        (
            "Ещё один фрагмент текста, скопированный раньше в этой сессии, чтобы список прокручивался.".to_string(),
            clipt - Duration::from_secs(43200),
        ),
    ];
    // A screenshot entry in the middle of the list proves thumbnails render.
    let snap_files = std::env::temp_dir().join("mellowbar_snaps");
    let _ = std::fs::create_dir_all(&snap_files);
    let shot = snap_files.join("shot-demo.bmp");
    let _ = std::fs::write(&shot, solid_bmp(0x3B82F6));
    app.clip_history.insert(
        1,
        (
            format!("{}{}", app::CLIP_IMAGE_PREFIX, shot.to_string_lossy()),
            clipt - Duration::from_secs(55),
        ),
    );
    render(&mut r, &mut app, "expanded_clip");

    // the clipboard page in its full, downward-expanded size
    app.panel_h = app::CLIP_PANEL_H;
    render(&mut rtall, &mut app, "expanded_clip_tall");
    app.clip_scroll = app.clip_max_scroll;
    render(&mut rtall, &mut app, "expanded_clip_tall_bottom");
    app.clip_scroll = 0.0;
    app.panel_h = app::PANEL_H;

    app.tab = Tab::Files;
    app.panel_h = app::FILES_PANEL_H;
    app.files.clear();
    render(&mut rtall, &mut app, "expanded_files_empty");
    let wav = snap_files.join("track_final_master.wav");
    let _ = std::fs::write(&wav, vec![0u8; 1_310_720]);
    let png = snap_files.join("cover_art.png");
    let _ = std::fs::write(&png, solid_bmp(0x2ECC71));
    let txt = snap_files.join("notes.txt");
    let _ = std::fs::write(&txt, "Идеи для острова: мягкое появление, тонкий эквалайзер.\n".repeat(40));
    let pdf = snap_files.join("pve_event_report.pdf");
    let _ = std::fs::write(&pdf, vec![0u8; 3_460_000]);
    let png2 = snap_files.join("screenshot_final.png");
    let _ = std::fs::write(&png2, solid_bmp(0x8B5CF6));
    let zip = snap_files.join("logs_archive.zip");
    let _ = std::fs::write(&zip, vec![0u8; 12_400_000]);
    let xls = snap_files.join("budget_2026.xlsx");
    let _ = std::fs::write(&xls, vec![0u8; 240_000]);
    app.files = vec![
        wav.to_string_lossy().to_string(),
        png.to_string_lossy().to_string(),
        txt.to_string_lossy().to_string(),
        pdf.to_string_lossy().to_string(),
        png2.to_string_lossy().to_string(),
        zip.to_string_lossy().to_string(),
        xls.to_string_lossy().to_string(),
    ];
    app.file_page = 0;
    render(&mut rtall, &mut app, "expanded_files");
    app.file_page = 1;
    render(&mut rtall, &mut app, "expanded_files_page2");
    app.file_page = 0;

    app.tab = Tab::Weather;
    app.panel_h = app::WEATHER_PANEL_H;
    app.settings.weather_city = "Москва".to_string();
    app.weather = Some(weather::demo());
    app.weather_loading = false;
    app.weather_error = None;
    render(&mut rtall, &mut app, "expanded_weather");
    app.set_skin_now(IslandSkin::Liquid);
    app.liquid.energy = 0.14;
    app.liquid.phase = 0.4;
    app.liquid.poke = 0.0;
    app.liquid.squash = 0.0;
    app.liquid.tilt = 0.0;
    app.liquid.lean_x = 0.0;
    app.liquid.lean_y = 0.0;
    app.liquid.pull = 0.0;
    app.liquid.stretch = 0.0;
    app.pointer = Some((140.0, 250.0));
    render(&mut rtall, &mut app, "expanded_weather_liquid");
    app.set_skin_now(IslandSkin::Static);
    app.pointer = None;
    app.liquid.energy = 0.0;
    app.liquid.phase = 0.0;
    app.liquid.pull = 0.0;
    app.weather_focused = true;
    app.weather_edit = app::Sel::at(app.settings.weather_city.chars().count());
    render(&mut rtall, &mut app, "expanded_weather_editing");
    app.weather_focused = false;
    app.weather_error = Some("Нет подключения к интернету".to_string());
    render(&mut rtall, &mut app, "expanded_weather_stale");
    app.weather_error = None;
    app.weather = None;
    app.weather_loading = true;
    render(&mut rtall, &mut app, "expanded_weather_loading");
    app.weather_loading = false;
    app.settings.theme = IslandTheme::Light;
    app.weather = Some(weather::demo());
    render(&mut rtall, &mut app, "expanded_weather_light");
    app.settings.theme = IslandTheme::Dark;
    app.weather = None;
    app.panel_h = app::PANEL_H;

    app.tab = Tab::Discord;
    app.panel_h = app::DISCORD_PANEL_H;
    app.settings.discord_client_id.clear();
    app.discord_snap = discord::Snapshot::empty(discord::Mode::Setup, "нужен Application ID");
    render(&mut rtall, &mut app, "expanded_discord_setup");

    app.settings.discord_client_id = "123456789012345678".to_string();
    app.discord_snap =
        discord::Snapshot::empty(discord::Mode::NeedAuth, "нажми «Подключить»");
    render(&mut rtall, &mut app, "expanded_discord_auth");

    app.discord_snap =
        discord::Snapshot::empty(discord::Mode::Connecting, "подключаемся к Discord…");
    render(&mut rtall, &mut app, "expanded_discord_connecting");

    app.discord_snap = discord::Snapshot::empty(discord::Mode::Offline, "Discord не запущен");
    render(&mut rtall, &mut app, "expanded_discord_offline");

    app.discord_snap = discord::Snapshot::empty(
        discord::Mode::Error,
        "Неверный Application ID — проверь ID приложения",
    );
    render(&mut rtall, &mut app, "expanded_discord_error");

    let mut live = discord::Snapshot::empty(discord::Mode::Connected, "клиент подключён");
    live.guild = "Mellow Bar".to_string();
    live.channel = "Mellow Lounge".to_string();
    live.channel_id = "1".to_string();
    live.guild_id = "2".to_string();
    live.last_channel = "1".to_string();
    live.joined = true;
    live.account = "MELLOW".to_string();
    live.account_username = "mellow".to_string();
    live.can_video = true;
    live.can_screenshare = true;
    live.users = vec![
        discord::User {
            name: "Эндервась".to_string(),
            username: "endervas".to_string(),
            muted: false,
            speaking: true,
            color: 0x57F287,
            is_self: true,
            avatar: String::new(),
        },
        discord::User {
            name: "Незервась".to_string(),
            username: "nethervas".to_string(),
            muted: true,
            speaking: false,
            color: 0xEB459E,
            is_self: false,
            avatar: String::new(),
        },
        discord::User {
            name: "Крипервась".to_string(),
            username: "creeper".to_string(),
            muted: false,
            speaking: false,
            color: 0x5865F2,
            is_self: false,
            avatar: String::new(),
        },
        discord::User {
            name: "Алмазвась".to_string(),
            username: "diamondvas".to_string(),
            muted: false,
            speaking: false,
            color: 0xFEE75C,
            is_self: false,
            avatar: String::new(),
        },
        discord::User {
            name: "Mira".to_string(),
            username: "mira".to_string(),
            muted: false,
            speaking: false,
            color: 0x57F287,
            is_self: false,
            avatar: String::new(),
        },
        discord::User {
            name: "Sable".to_string(),
            username: "sable".to_string(),
            muted: true,
            speaking: false,
            color: 0xEB459E,
            is_self: false,
            avatar: String::new(),
        },
        discord::User {
            name: "Kite".to_string(),
            username: "kite".to_string(),
            muted: false,
            speaking: false,
            color: 0x5865F2,
            is_self: false,
            avatar: String::new(),
        },
        discord::User {
            name: "Nox".to_string(),
            username: "nox".to_string(),
            muted: false,
            speaking: false,
            color: 0xFFD60A,
            is_self: false,
            avatar: String::new(),
        },
    ];
    app.discord_snap = live.clone();
    render(&mut rtall, &mut app, "expanded_discord_live");
    app.discord_settings = true;
    render(&mut rtall, &mut app, "expanded_discord_settings");
    app.discord_settings = false;
    app.discord_scroll = 80.0;
    app.discord_scroll_target = 80.0;
    render(&mut rtall, &mut app, "expanded_discord_scroll");
    app.discord_scroll = 0.0;
    app.discord_scroll_target = 0.0;
    app.discord_snap.camera_on = true;
    app.discord_snap.screen_on = true;
    render(&mut rtall, &mut app, "expanded_discord_sharing");
    app.discord_snap.mic_muted = true;
    app.discord_snap.deafened = true;
    render(&mut rtall, &mut app, "expanded_discord_muted");
    app.discord_snap = live.clone();
    app.discord_snap.joined = false;
    app.discord_snap.channel.clear();
    app.discord_snap.users.clear();
    render(&mut rtall, &mut app, "expanded_discord_left");
    app.discord_snap = live;
    app.settings.theme = IslandTheme::Light;
    render(&mut rtall, &mut app, "expanded_discord_light");
    app.settings.theme = IslandTheme::Dark;
    app.set_skin_now(IslandSkin::Liquid);
    app.liquid.energy = 0.0;
    app.liquid.phase = 0.0;
    render(&mut rtall, &mut app, "expanded_discord_liquid");
    app.set_skin_now(IslandSkin::Static);
    app.settings.discord_client_id.clear();
    app.panel_h = app::PANEL_H;

    app.tab = Tab::Metrics;
    app.panel_h = app::METRICS_PANEL_H;
    app.sampler.current = system::Metrics {
        cpu: 39.0,
        gpu: 46.0,
        ram: 64.0,
        down: 63.0 * 1024.0,
        up: 55.0 * 1024.0,
    };
    render(&mut rtall, &mut app, "expanded_metrics");
    app.panel_h = app::PANEL_H;

    app.tab = Tab::Settings;
    app.settings_scroll = 0.0;
    render(&mut r, &mut app, "expanded_settings");
    app.vpn_active = true;
    app.vpn_country = Some("SE".into());
    render(&mut r, &mut app, "expanded_settings_vpn");
    // active microphone owner is shown to the left of the VPN badge here
    app.mic_app = Some("Obs64".into());
    render(&mut r, &mut app, "expanded_settings_vpn_mic");
    app.mic_app = None;
    app.vpn_country = None;
    render(&mut r, &mut app, "expanded_settings_vpn_unknown");
    app.vpn_active = false;
    app.vpn_country = None;

    // the new clock and delay controls below the fold
    app.settings_scroll = 100.0;
    render(&mut r, &mut app, "expanded_settings_clock");
    app.settings_scroll = 200.0;
    render(&mut r, &mut app, "expanded_settings_delays");
    app.settings_scroll = 0.0;

    // scrolled to reveal theme, colour and system rows
    app.settings_scroll = app.settings_max_scroll;
    render(&mut r, &mut app, "expanded_settings_bottom");
    app.settings_scroll = app.settings_max_scroll * 0.30;
    render(&mut r, &mut app, "expanded_settings_buttons");
    app.settings_scroll = app.settings_max_scroll * 0.55;
    render(&mut r, &mut app, "expanded_settings_middle");
    app.settings_scroll = app.settings_max_scroll * 0.78;
    render(&mut r, &mut app, "expanded_settings_color");
    app.settings_scroll = 0.0;

    // light theme
    app.settings.theme = IslandTheme::Light;
    app.settings.island_color = None;
    render(&mut r, &mut app, "expanded_settings_light");
    app.settings_scroll = app.settings_max_scroll;
    render(&mut r, &mut app, "expanded_settings_light_bottom");
    app.settings_scroll = 0.0;

    // custom colour + notch shape
    app.settings.theme = IslandTheme::Dark;
    app.settings.island_color = Some(0x1F2A44);
    app.set_shape_now(IslandShape::Notch);
    render(&mut r, &mut app, "expanded_settings_custom");
    app.settings_scroll = app.settings_max_scroll;
    render(&mut r, &mut app, "expanded_settings_custom_bottom");
    app.settings_scroll = 0.0;

    // the settings page in its full, downward-expanded size
    app.tab = Tab::Settings;
    app.panel_h = app::SETTINGS_PANEL_H;
    app.settings_scroll = 0.0;
    render(&mut rtall, &mut app, "expanded_settings_tall");
    app.settings_scroll = app.settings_max_scroll;
    render(&mut rtall, &mut app, "expanded_settings_tall_bottom");
    app.settings_scroll = 0.0;
    app.panel_h = app::PANEL_H;

    // category pages: appearance and the AI connection
    app.settings.theme = IslandTheme::Dark;
    app.settings.island_color = None;
    app.settings.accent_color = crate::system::DEFAULT_ACCENT;
    app.set_shape_now(IslandShape::Capsule);
    app.tab = Tab::Settings;
    app.panel_h = app::SETTINGS_PANEL_H;
    app.settings_section = app::SettingsSection::Appearance;
    app.settings_scroll = 0.0;
    render(&mut rtall, &mut app, "expanded_settings_appearance");
    app.settings_scroll = app.settings_max_scroll;
    render(&mut rtall, &mut app, "expanded_settings_appearance_bottom");
    // Tab toggles: three pages disabled, so the header bar already misses
    // those icons while the grid marks them off. Render with the default
    // orange accent so both chip states are easy to compare.
    let saved_accent = app.settings.accent_color;
    app.settings.accent_color = crate::system::DEFAULT_ACCENT;
    app.settings.hidden_tabs = (1 << 0) | (1 << 2) | (1 << 6);
    app.settings_scroll = app.settings_max_scroll;
    render(&mut rtall, &mut app, "expanded_settings_tabs");
    app.settings.accent_color = saved_accent;
    app.settings.hidden_tabs = 0;
    app.settings_scroll = 0.0;
    // Purple accent + translucent body, to preview both new controls.
    app.settings.accent_color = 0xBF5AF2;
    app.settings.opacity = 62;
    render(&mut rtall, &mut app, "expanded_settings_accent");
    app.settings.accent_color = crate::system::DEFAULT_ACCENT;
    app.settings.opacity = 100;
    // Skin picker: the selector and its hint in one frame.
    app.set_skin_now(IslandSkin::Liquid);
    app.settings_scroll = 0.0;
    render(&mut rtall, &mut app, "expanded_settings_liquid_skin");
    app.set_skin_now(IslandSkin::Static);
    app.settings_scroll = 0.0;
    app.settings_section = app::SettingsSection::Ai;
    app.settings_scroll = 0.0;
    render(&mut rtall, &mut app, "expanded_settings_ai");
    app.settings_scroll = app.settings_max_scroll;
    render(&mut rtall, &mut app, "expanded_settings_ai_bottom");
    // Focused prompt with everything selected, to check the wrapped editor.
    let saved_prompt = app.settings.ai_system.clone();
    app.settings.ai_system = format!(
        "{} {} {}",
        saved_prompt,
        "Отвечай кратко, по делу и без лишних вступлений.",
        "Если задача требует файлов, сначала посмотри список папки, затем читай нужные файлы. Не выдумывай пути."
    );
    app.ai_focus = Some(app::AiField::System);
    app.ai_edit = app::Sel {
        caret: app.settings.ai_system.chars().count(),
        anchor: 0,
    };
    // First pass measures the taller page, then render it scrolled to the end
    // where the prompt lives. The same file name is overwritten.
    app.settings_scroll = 0.0;
    app.settings_scroll_target = 0.0;
    render(&mut rtall, &mut app, "expanded_settings_ai_prompt");
    app.settings_scroll = app.settings_max_scroll;
    app.settings_scroll_target = app.settings_max_scroll;
    render(&mut rtall, &mut app, "expanded_settings_ai_prompt");
    app.ai_focus = None;
    app.ai_edit = app::Sel::default();
    app.settings.ai_system = saved_prompt;
    // Update card: the real check needs the network, so the scene shows a
    // release one minor version ahead of this build.
    app.settings_section = app::SettingsSection::Updates;
    app.update_state = update::State::Available(update::Release {
        tag: "v1.1.0".to_string(),
        version: "1.1.0".to_string(),
        page: "https://github.com/fenamental/MellowBar/releases/tag/v1.1.0".to_string(),
        exe_url: Some("https://github.com/fenamental/MellowBar/releases/download/v1.1.0/MellowBar.exe".to_string()),
        exe_name: "MellowBar.exe".to_string(),
    });
    app.settings_scroll = 0.0;
    render(&mut rtall, &mut app, "expanded_settings_update");
    app.update_state = update::State::Idle;
    app.settings_section = app::SettingsSection::General;
    app.settings_scroll = 0.0;

    // assistant tab
    app.tab = Tab::Chat;
    app.panel_h = app::CHAT_PANEL_H;
    app.chat.clear();
    app.chat_input.clear();
    app.chat_focused = false;
    app.chat_pending = false;
    app.chat_error = None;
    app.chat_scroll = 0.0;
    app.chat_max_scroll = 0.0;
    app.chat_follow = true;
    app.chat_id = 0;
    app.chat_title = "Новый диалог".to_string();
    app.chats.clear();
    app.chat_history_open = false;
    app.pending_approval = None;
    render(&mut rtall, &mut app, "expanded_chat_empty");
    app.chat = vec![
        app::ChatMsg::user("Какая сейчас погода в Москве?"),
        app::ChatMsg::assistant(
            "Не вижу прогноз без доступа к сети, но могу подсказать: за окном лучше проверить приложение погоды. Хотите, напомню через час?",
        ),
        app::ChatMsg::user("Да, напомни через час проверить погоду."),
    ];
    app.chat_title = "Погода и напоминание".to_string();
    app.chat_input = "И ещё добавь в заметки".into();
    app.chat_focused = true;
    app.chat_edit = app::Sel::at(app.chat_input.chars().count());
    render(&mut rtall, &mut app, "expanded_chat");

    // Drag-selected part of a reply: highlighted range, copyable with Ctrl+C.
    app.chat_sel = Some(app::ChatSel {
        msg: 1,
        anchor: 12,
        caret: 78,
    });
    render(&mut rtall, &mut app, "expanded_chat_selected");
    app.chat_sel = None;

    // The bottom grip makes the chat page much taller; a copied reply gets a
    // green check and a small confirmation pill.
    app.chat_panel_h = app::CHAT_PANEL_MAX_H;
    app.panel_h = app::CHAT_PANEL_MAX_H;
    app.chat_copied = Some((1, std::time::Instant::now()));
    app.chat_scroll = 0.0;
    render(&mut rtall, &mut app, "expanded_chat_tall_copied");
    app.chat_copied = None;
    app.chat_panel_h = app::CHAT_PANEL_H;
    app.panel_h = app::CHAT_PANEL_H;

    app.chat_input = "Пожалуйста, сделай короткое резюме всего, что мы обсудили выше, и предложи следующий шаг для проекта, чтобы я мог просто нажать «Отправить» и продолжить.".into();
    app.chat_edit = app::Sel::at(app.chat_input.chars().count());
    app.chat_scroll_x = 0.0;
    render(&mut rtall, &mut app, "expanded_chat_long");
    app.chat_input.clear();
    app.chat_edit = app::Sel::default();
    app.chat_scroll_x = 0.0;
    app.chat_pending = true;
    app.chat_input.clear();
    app.chat_focused = false;
    render(&mut rtall, &mut app, "expanded_chat_pending");
    app.chat_pending = false;

    // agent turn: user task, file read, edit and a final answer
    let call_read = app::ToolCall {
        id: "call_1".into(),
        item_id: "fc_call_1".into(),
        name: "read_file".into(),
        arguments: "{\"path\":\"src/ui.rs\"}".into(),
    };
    let call_edit = app::ToolCall {
        id: "call_2".into(),
        item_id: "fc_call_2".into(),
        name: "edit_file".into(),
        arguments: "{\"path\":\"src/ui.rs\"}".into(),
    };
    app.chat = vec![
        app::ChatMsg::user("Добавь отступ у заголовка и проверь сборку."),
        app::ChatMsg::assistant_turn("", std::slice::from_ref(&call_read)),
        app::ChatMsg::tool_result(
            "call_1",
            "read_file · src/ui.rs",
            true,
            "  120\tfn panel(\n  121\t    r: &mut Renderer,\n  122\t    app: &mut App,\n",
        ),
        app::ChatMsg::assistant_turn("", std::slice::from_ref(&call_edit)),
        app::ChatMsg::tool_result(
            "call_2",
            "edit_file · src/ui.rs",
            true,
            "Обновлено src/ui.rs (совпадений: 1)",
        ),
        app::ChatMsg::assistant(
            "Готово: поправил отступ в src/ui.rs и проверил файл. Дальше могу запустить cargo check.",
        ),
    ];
    app.chat_title = "Правка src/ui.rs".to_string();
    render(&mut rtall, &mut app, "expanded_chat_agent");
    app.pending_approval = Some(agent::Approval {
        summary: "Запустить команду: cargo check".into(),
    });
    render(&mut rtall, &mut app, "expanded_chat_approval");
    app.pending_approval = None;
    app.chats = vec![
        system::Chat {
            id: 1,
            title: "Правка src/ui.rs".to_string(),
            updated: 1_700_000_000,
            messages: Vec::new(),
        },
        system::Chat {
            id: 2,
            title: "Погода и напоминание".to_string(),
            updated: 1_699_000_000,
            messages: Vec::new(),
        },
        system::Chat {
            id: 3,
            title: "Настройка VPN".to_string(),
            updated: 1_698_000_000,
            messages: Vec::new(),
        },
    ];
    app.chat_history_open = true;
    render(&mut rtall, &mut app, "expanded_chat_history");
    app.chat_history_open = false;
    app.chat.clear();
    app.panel_h = app::PANEL_H;

    // app picker
    app.picker = Some(vec![
        "chrome.exe".into(),
        "firefox.exe".into(),
        "opencode.exe".into(),
        "spotify.exe".into(),
        "discord.exe".into(),
        "telegram.exe".into(),
    ]);
    render(&mut r, &mut app, "expanded_settings_picker");
    app.picker = None;

    app.set_shape_now(IslandShape::Capsule);
    app.settings.island_color = None;

    // ---- New Year mode: garland around the edge, snow inside the page ----
    app.settings.new_year_snow = true;
    app.settings.new_year_garland = true;
    app.settings.theme = IslandTheme::Dark;
    app.settings_section = app::SettingsSection::Appearance;
    app.settings_scroll = 0.0;
    app.settings_scroll_target = 0.0;
    app.set_shape_now(IslandShape::Capsule);
    app.set_skin_now(IslandSkin::Static);
    app.tab = Tab::Music;
    app.panel_h = app::MUSIC_PANEL_H + app::MUSIC_DOCK_H;
    app.snap.has = true;
    app.snap.playing = true;
    app.eq = [4.0, 10.0, 13.0, 11.5, 9.0, 5.0];
    app.privacy = (true, true);
    app.picker = None;
    for _ in 0..40 {
        app.snow_step(0.05);
    }

    // the collapsed capsule gets the full ring of lights
    app.expanded = false;
    app.t = 0.0;
    app.c = 0.0;
    app.snap.has = false;
    app.settings.clock_in_island = true;
    app.privacy = (true, false);
    app.pill_w = app.pill_target_w();
    render(&mut r, &mut app, "newyear_collapsed");

    app.expanded = true;
    app.t = 1.0;
    app.c = 1.0;
    app.snap.has = true;
    app.snap.playing = true;
    app.privacy = (true, true);
    render(&mut rtall, &mut app, "expanded_newyear");

    app.set_shape_now(IslandShape::Notch);
    render(&mut rtall, &mut app, "expanded_newyear_notch");

    app.set_shape_now(IslandShape::Capsule);
    app.settings.theme = IslandTheme::Light;
    render(&mut rtall, &mut app, "expanded_newyear_light");
    app.settings.theme = IslandTheme::Dark;

    app.set_skin_now(IslandSkin::Liquid);
    let (npx, npy, npw, _, _) = app.panel_geom();
    app.pointer = Some((npx + npw * 0.58, npy - 10.0));
    app.liquid.energy = 0.9;
    app.liquid.phase = 1.1;
    app.liquid.tilt = 0.025;
    app.liquid.lean_x = 1.6;
    app.liquid.pull = 0.8;
    render(&mut rtall, &mut app, "expanded_newyear_liquid");
    app.set_skin_now(IslandSkin::Static);
    app.pointer = None;
    app.liquid.energy = 0.0;
    app.liquid.tilt = 0.0;
    app.liquid.lean_x = 0.0;
    app.liquid.pull = 0.0;

    // the Appearance page with both holiday switches visible
    app.tab = Tab::Settings;
    app.panel_h = app::SETTINGS_PANEL_H;
    app.settings_section = app::SettingsSection::Appearance;
    render(&mut rtall, &mut app, "expanded_newyear_settings");

    app.settings.new_year_snow = false;
    app.settings.new_year_garland = false;
    app.settings.theme = IslandTheme::Dark;
    app.tab = Tab::Music;
    app.panel_h = app::PANEL_H;
    app.expanded = false;
    app.t = 0.0;
    app.c = 0.0;

    let _ = std::fs::write(format!("{}\\done.txt", dir), "ok");
}





