//! GitHub release check and in-place self update.
//!
//! The island asks the GitHub REST API for the newest release in the
//! background. When its tag is newer than the running build, the settings page
//! shows an update card with a single button. Updating downloads the release
//! `.exe`, swaps it with the running one (Windows lets you rename a live
//! image) and restarts the app from a tiny copy of itself so the single
//! instance mutex is free again. User data in `%APPDATA%\MellowBar` is kept.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::ai;

/// Version of the running build.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// A published release with something worth installing.
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    /// Tag as written in the repository, e.g. `v1.1.0`.
    pub tag: String,
    /// Tag without the `v`, e.g. `1.1.0`.
    pub version: String,
    /// Release page, used when the download cannot be applied in place.
    pub page: String,
    /// Direct link to the `.exe` asset, when the release has one.
    pub exe_url: Option<String>,
    pub exe_name: String,
}

/// Where the update card currently stands.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// Nothing checked yet (or the newest release is already installed).
    Idle,
    Checking,
    Available(Release),
    /// Download + swap are running on a worker thread.
    Installing,
    Failed(String),
}

pub enum Event {
    None,
    Found(Release),
    Failed(String),
}

/// Normalises `owner/name` and builds the "latest release" API URL.
fn api_url(repo: &str) -> Option<String> {
    let repo = repo.trim().trim_end_matches('/');
    let mut parts = repo.split('/');
    let owner = parts.next().unwrap_or("");
    let name = parts.next().unwrap_or("");
    if owner.is_empty() || name.is_empty() || parts.next().is_some() {
        return None;
    }
    let ok = |s: &str| {
        s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    if !ok(owner) || !ok(name) {
        return None;
    }
    Some(format!("https://api.github.com/repos/{repo}/releases/latest"))
}

fn page_url(repo: &str) -> String {
    format!("https://github.com/{}/releases", repo.trim().trim_end_matches('/'))
}

/// True when `version` is newer than the running build.
pub fn is_newer(version: &str) -> bool {
    match (parse_version(version), parse_version(VERSION)) {
        (Some(latest), Some(current)) => latest > current,
        _ => false,
    }
}

fn parse_version(raw: &str) -> Option<(u64, u64, u64)> {
    let core = raw
        .trim()
        .trim_start_matches(['v', 'V'])
        .split(['-', '+'])
        .next()?
        .trim();
    let mut nums = core.split('.');
    let major = nums.next()?.parse().ok()?;
    let minor = nums.next().unwrap_or("0").parse().ok()?;
    let patch = nums.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

/// Ask GitHub for the newest release. Never panics; network problems become
/// `Event::Failed` so the card can show them.
pub fn check(repo: &str) -> Event {
    let repo = repo.trim();
    if repo.is_empty() {
        return Event::Failed("Укажите репозиторий обновлений в settings.ini".to_string());
    }
    let Some(url) = api_url(repo) else {
        return Event::Failed("Адрес репозитория должен быть вида owner/name".to_string());
    };
    let text = match ai::get_text(&url) {
        Ok(text) => text,
        Err(err) => {
            let msg = if err.contains("404") {
                format!("Репозиторий {repo} не найден")
            } else if err.contains("403") {
                "GitHub временно ограничил запросы, попробуйте позже".to_string()
            } else {
                format!("Нет связи с GitHub ({err})")
            };
            return Event::Failed(msg);
        }
    };
    match parse_response(&text, repo) {
        Ok(event) => event,
        Err(msg) => Event::Failed(msg),
    }
}

fn parse_response(text: &str, repo: &str) -> Result<Event, String> {
    let json: serde_json::Value =
        serde_json::from_str(text).map_err(|_| "GitHub вернул неожиданный ответ".to_string())?;
    if let Some(msg) = json.get("message").and_then(|m| m.as_str()) {
        let msg = if msg.contains("Not Found") {
            format!("Репозиторий {repo} не найден")
        } else {
            msg.to_string()
        };
        return Err(msg);
    }
    if json.get("draft").and_then(|d| d.as_bool()).unwrap_or(false) {
        return Ok(Event::None);
    }
    let tag = json
        .get("tag_name")
        .and_then(|t| t.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if tag.is_empty() {
        return Err("В релизе нет тега версии".to_string());
    }
    let version = tag.trim_start_matches(['v', 'V']).to_string();
    if !is_newer(&version) {
        return Ok(Event::None);
    }
    let page = json
        .get("html_url")
        .and_then(|u| u.as_str())
        .map(|u| u.to_string())
        .unwrap_or_else(|| page_url(repo));

    // Prefer a ready-to-run exe; the release may only carry a zip, in which
    // case the update card falls back to the release page.
    let mut exe: Option<(String, String)> = None;
    if let Some(assets) = json.get("assets").and_then(|a| a.as_array()) {
        for asset in assets {
            let name = asset.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let url = asset
                .get("browser_download_url")
                .and_then(|u| u.as_str())
                .unwrap_or("");
            if name.is_empty() || url.is_empty() {
                continue;
            }
            if !name.to_ascii_lowercase().ends_with(".exe") {
                continue;
            }
            let preferred = name.to_ascii_lowercase().contains("mellowbar");
            if exe.is_none() || preferred {
                exe = Some((name.to_string(), url.to_string()));
            }
            if preferred {
                break;
            }
        }
    }

    Ok(Event::Found(Release {
        tag,
        version,
        page,
        exe_name: exe.as_ref().map(|e| e.0.clone()).unwrap_or_default(),
        exe_url: exe.map(|e| e.1),
    }))
}

/// Download `release` and put it in place of the running exe.
///
/// Returns once the replacement copy exists and the restart helper is running;
/// the caller must quit so the helper can start the new build.
pub fn install(release: &Release) -> Result<(), String> {
    let Some(url) = release.exe_url.as_deref() else {
        return Err("В релизе нет готового exe — скачайте его вручную".to_string());
    };
    let current = std::env::current_exe().map_err(|e| format!("Не нашёл свой exe: {e}"))?;
    if current.parent().is_none() {
        return Err("Не нашёл папку программы".to_string());
    }

    let pid = std::process::id();
    // A copy of the old build is used as the restart helper: it only waits for
    // this process to disappear and launches the updated exe afterwards.
    let helper = std::env::temp_dir().join(format!("mellowbar_update_{pid}.exe"));
    let helper = unique_exe_path(&helper);
    fs::copy(&current, &helper).map_err(|e| format!("Не смог подготовить обновление: {e}"))?;

    let bytes = match ai::get_bytes(url, 128 * 1024 * 1024) {
        Ok(bytes) => bytes,
        Err(err) => {
            let _ = fs::remove_file(&helper);
            return Err(format!("Скачивание не удалось: {err}"));
        }
    };
    // A release asset is a Windows binary; anything else is a broken download.
    if bytes.len() < 128 * 1024 || bytes.get(..2) != Some(b"MZ") {
        let _ = fs::remove_file(&helper);
        return Err("Скачанный файл не похож на MellowBar.exe".to_string());
    }

    let staging = current.with_extension("new.exe");
    if let Err(err) = fs::write(&staging, &bytes) {
        let _ = fs::remove_file(&helper);
        return Err(format!("Не смог сохранить обновление: {err}"));
    }

    // Windows allows renaming the image of a live process, but not replacing
    // it. So: running exe -> .old.exe, downloaded exe -> original name.
    let old = current.with_extension("old.exe");
    let _ = fs::remove_file(&old);
    if let Err(err) = fs::rename(&current, &old) {
        let _ = fs::remove_file(&staging);
        let _ = fs::remove_file(&helper);
        return Err(format!("Нет прав на замену файла: {err}"));
    }
    if let Err(err) = fs::rename(&staging, &current) {
        let _ = fs::rename(&old, &current);
        let _ = fs::remove_file(&helper);
        return Err(format!("Не смог заменить exe: {err}"));
    }

    let target = current.to_string_lossy().to_string();
    let spawned = Command::new(&helper)
        .args(["--update-wait", &pid.to_string(), &target])
        .spawn();
    if spawned.is_err() {
        // Nothing restarted: put the previous build back to keep the app usable.
        let _ = fs::rename(&current, &staging);
        let _ = fs::rename(&old, &current);
        let _ = fs::remove_file(&helper);
        return Err("Не смог запустить новую версию — попробуйте вручную".to_string());
    }
    Ok(())
}

fn unique_exe_path(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "mellowbar_update".to_string());
    let dir = path.parent().unwrap_or(Path::new("."));
    dir.join(format!("{stem}_{}.exe", std::process::id()))
}

/// Block until `pid` exits, then return. Used by the restart helper.
pub fn wait_for_pid(pid: u32) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };
    if pid == 0 {
        std::thread::sleep(Duration::from_secs(3));
        return;
    }
    unsafe {
        match OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            Ok(handle) => {
                let _ = WaitForSingleObject(handle, 30_000);
                let _ = CloseHandle(handle);
            }
            // The process is already gone (or not ours); a short pause is
            // enough for the loader to release the image.
            Err(_) => std::thread::sleep(Duration::from_secs(2)),
        }
    }
}

/// Remove leftovers of a previous update: the replaced build, a partial
/// download and old restart helpers in the temp folder.
pub fn cleanup() {
    if let Ok(current) = std::env::current_exe() {
        let _ = fs::remove_file(current.with_extension("old.exe"));
        let _ = fs::remove_file(current.with_extension("new.exe"));
    }
    if let Ok(entries) = fs::read_dir(std::env::temp_dir()) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("mellowbar_update_") && name.ends_with(".exe") {
                // Fails while a helper is still running; it will clean up next
                // time this app starts.
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One patch above the running build, so the tests never go stale when the
    /// version is bumped for a release.
    fn next_version() -> String {
        let (major, minor, patch) = parse_version(VERSION).expect("valid crate version");
        format!("{major}.{minor}.{}", patch + 1)
    }

    #[test]
    fn versions_compare_numerically() {
        let (major, minor, patch) = parse_version(VERSION).unwrap();
        let newer = next_version();
        assert!(is_newer(&newer));
        assert!(is_newer(&format!("v{newer}")));
        assert!(is_newer(&format!("{}.0.0", major + 1)));
        assert!(!is_newer(VERSION));
        assert!(!is_newer("0.0.1"));
        // Missing components count as zero.
        assert_eq!(parse_version("1.1"), parse_version("1.1.0"));
        assert_eq!(parse_version("2"), Some((2, 0, 0)));
        // A pre-release of the same number is not newer than the release.
        assert!(!is_newer(&format!("{major}.{minor}.{patch}-beta")));
    }

    #[test]
    fn release_json_picks_exe_asset() {
        let v = next_version();
        let body = r#"{
            "tag_name": "v__V__",
            "html_url": "https://github.com/a/b/releases/tag/v__V__",
            "assets": [
                {"name": "MellowBar-__V__-win64.zip", "browser_download_url": "https://x/a.zip"},
                {"name": "MellowBar.exe", "browser_download_url": "https://x/a.exe"}
            ]
        }"#
        .replace("__V__", &v);
        match parse_response(&body, "a/b").unwrap() {
            Event::Found(release) => {
                assert_eq!(release.version, v);
                assert_eq!(release.exe_url.as_deref(), Some("https://x/a.exe"));
            }
            _ => panic!("expected a new release"),
        }
    }

    #[test]
    fn older_release_is_ignored() {
        let body = r#"{"tag_name": "v0.1.0", "html_url": "https://x"}"#;
        assert!(matches!(parse_response(body, "a/b"), Ok(Event::None)));
    }
}
