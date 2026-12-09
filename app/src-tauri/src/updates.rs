//! Updates from GitHub Releases, without a signing key.
//!
//! Audio Router checks 15 s after it starts and then once a day (if the user leaves automatic
//! checks on). It asks the GitHub API for the latest release, and on an installed copy it
//! downloads the x64 installer over HTTPS in the background, checks its size and the SHA-256
//! digest GitHub publishes for it, and offers "Restart to update". The update runs the NSIS
//! installer in passive mode, which starts Audio Router again when done.
//!
//! There is deliberately no update signing key: nothing can be lost that would stop installed
//! copies from updating. Trust comes from HTTPS and the GitHub release itself.
//!
//! A portable copy (no `uninstall.exe` next to the exe) cannot update itself: it only says a
//! new version is available and links to the release.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::AppHandle;

/// The latest published release (drafts and pre-releases are not returned).
const RELEASES_API: &str = "https://api.github.com/repos/MaRCoilBRaZ/AudioRouter/releases/latest";
/// Testing only: another URL that answers like [`RELEASES_API`]. Plain `http` is accepted for
/// loopback addresses only.
const UPDATE_URL_ENV: &str = "AUDIO_ROUTER_UPDATE_URL";
/// The release asset to install, as the release workflow names it.
const SETUP_SUFFIX: &str = "_x64-setup.exe";
/// Under `%TEMP%`; emptied before each download.
const DOWNLOAD_DIR: &str = "AudioRouter-update";
/// NSIS installer arguments, as tauri-plugin-updater passes them: passive (progress only),
/// update mode (keeps the old version's uninstaller from running), restart the app at the end.
const INSTALLER_ARGS: &str = "/P /UPDATE /R";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const READ_TIMEOUT: Duration = Duration::from_secs(60);
const API_TIMEOUT: Duration = Duration::from_secs(30);

const SETTINGS_FILE: &str = "updates.json";
const RESTART_MARKER_FILE: &str = "update-restart.json";
const FIRST_CHECK_DELAY: Duration = Duration::from_secs(15);
const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
/// A restart marker older than this is ignored: the update did not restart Audio Router.
const RESTART_MARKER_MAX_AGE_MS: u64 = 10 * 60 * 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum UpdateStatus {
    Idle,
    Checking,
    UpToDate,
    Downloading,
    /// Downloaded and verified; installs with "Restart to update".
    Ready,
    /// A newer version exists but this copy cannot install it (portable).
    Available,
    Installing,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateView {
    pub status: UpdateStatus,
    pub current_version: String,
    /// The newer version, when one was found.
    pub version: Option<String>,
    pub notes: Option<String>,
    pub downloaded_pct: Option<f32>,
    /// What went wrong, in plain words.
    pub error: Option<String>,
    /// The technical reason, for reporting a problem.
    pub error_detail: Option<String>,
    pub last_checked_unix_ms: Option<u64>,
    pub auto_check: bool,
    /// False for a portable copy, which can only link to the release page.
    pub can_install: bool,
    /// Set after an update restart: the version that was just installed.
    pub updated_to: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateSettings {
    #[serde(default = "default_true")]
    check_for_updates: bool,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            check_for_updates: true,
        }
    }
}

fn default_true() -> bool {
    true
}

/// Written just before the installer starts, read by the next Audio Router start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RestartMarker {
    from_version: String,
    resume_listen_together: bool,
    at_unix_ms: u64,
}

const CHECK_FAILED: &str =
    "Couldn't check for updates. Check your internet connection, then try again.";

/// A failed check or download: a message for the user and the technical reason.
struct Failure {
    message: String,
    detail: String,
}

impl Failure {
    fn new(message: impl Into<String>, detail: impl std::fmt::Display) -> Self {
        Self {
            message: message.into(),
            detail: detail.to_string(),
        }
    }
}

pub type ChangeCallback = Box<dyn Fn(&UpdateView) + Send + Sync>;
/// Runs right before the installer starts and this process exits.
pub type BeforeExit = Arc<dyn Fn() + Send + Sync>;

/// A downloaded and verified installer.
#[derive(Clone)]
struct Pending {
    version: String,
    path: PathBuf,
}

struct Inner {
    view: UpdateView,
    pending: Option<Pending>,
    busy: bool,
}

pub struct Updates {
    app: AppHandle,
    config_dir: PathBuf,
    on_change: ChangeCallback,
    before_exit: BeforeExit,
    inner: Mutex<Inner>,
}

impl Updates {
    pub fn new(
        app: AppHandle,
        config_dir: PathBuf,
        on_change: ChangeCallback,
        before_exit: BeforeExit,
    ) -> Arc<Self> {
        let settings = load_settings(&config_dir);
        let view = UpdateView {
            status: UpdateStatus::Idle,
            current_version: app.package_info().version.to_string(),
            version: None,
            notes: None,
            downloaded_pct: None,
            error: None,
            error_detail: None,
            last_checked_unix_ms: None,
            auto_check: settings.check_for_updates,
            can_install: is_installed_copy(),
            updated_to: None,
        };
        Arc::new(Self {
            app,
            config_dir,
            on_change,
            before_exit,
            inner: Mutex::new(Inner {
                view,
                pending: None,
                busy: false,
            }),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    pub fn view(&self) -> UpdateView {
        self.lock().view.clone()
    }

    fn publish(&self) {
        let view = self.view();
        (self.on_change)(&view);
    }

    fn modify(&self, f: impl FnOnce(&mut Inner)) {
        f(&mut self.lock());
        self.publish();
    }

    /// Checks 15 s after start, then once a day, while automatic checks are on.
    pub fn start_schedule(self: &Arc<Self>) {
        let me = Arc::clone(self);
        let _ = std::thread::Builder::new()
            .name("update-check".into())
            .spawn(move || {
                std::thread::sleep(FIRST_CHECK_DELAY);
                loop {
                    if me.lock().view.auto_check {
                        tauri::async_runtime::block_on(me.check());
                    }
                    std::thread::sleep(CHECK_INTERVAL);
                }
            });
    }

    /// Looks for a newer version and, on an installed copy, downloads it.
    pub async fn check(&self) -> UpdateView {
        {
            let mut g = self.lock();
            if g.busy {
                return g.view.clone();
            }
            g.busy = true;
            g.view.status = UpdateStatus::Checking;
            g.view.error = None;
            g.view.error_detail = None;
        }
        self.publish();

        let result = self.check_and_download().await;

        self.modify(|g| {
            g.busy = false;
            g.view.last_checked_unix_ms = Some(now_unix_ms());
            if let Err(failure) = result {
                g.view.status = UpdateStatus::Error;
                g.view.error = Some(failure.message);
                g.view.error_detail = Some(failure.detail);
                g.view.downloaded_pct = None;
            }
        });
        self.view()
    }

    async fn check_and_download(&self) -> Result<(), Failure> {
        let current = self.view().current_version;
        let client = http_client(&current).map_err(|e| Failure::new(CHECK_FAILED, e))?;
        let release = fetch_latest_release(&client).await?;

        let newer = release.as_ref().filter(|r| is_newer(&r.version, &current));
        let Some(release) = newer else {
            self.modify(|g| {
                g.pending = None;
                g.view.status = UpdateStatus::UpToDate;
                g.view.version = None;
                g.view.notes = None;
                g.view.downloaded_pct = None;
            });
            return Ok(());
        };

        let version = release.version.to_string();
        let download = {
            let mut g = self.lock();
            g.view.version = Some(version.clone());
            g.view.notes = release.notes.clone();
            if g
                .pending
                .as_ref()
                .is_some_and(|p| p.version == version && p.path.is_file())
            {
                g.view.status = UpdateStatus::Ready;
                false
            } else if g.view.can_install {
                g.pending = None;
                g.view.status = UpdateStatus::Downloading;
                g.view.downloaded_pct = Some(0.0);
                true
            } else {
                g.view.status = UpdateStatus::Available;
                false
            }
        };
        self.publish();
        if !download {
            return Ok(());
        }

        let download_failed = format!("Couldn't download Audio Router {version}. Try again later.");
        let Some(asset) = release.setup.as_ref() else {
            return Err(Failure::new(
                download_failed,
                format!("the release has no *{SETUP_SUFFIX} file"),
            ));
        };
        let path = self
            .download(&client, asset, &version)
            .await
            .map_err(|detail| Failure::new(download_failed, detail))?;

        self.modify(|g| {
            g.pending = Some(Pending { version, path });
            g.view.status = UpdateStatus::Ready;
            g.view.downloaded_pct = None;
        });
        Ok(())
    }

    /// Downloads the installer to `%TEMP%\AudioRouter-update`, checking size and SHA-256.
    async fn download(
        &self,
        client: &reqwest::Client,
        asset: &SetupAsset,
        version: &str,
    ) -> Result<PathBuf, String> {
        let url = reqwest::Url::parse(&asset.url).map_err(|e| format!("bad download URL: {e}"))?;
        if !is_allowed_url(&url) {
            return Err(format!("refused a download URL that is not HTTPS: {url}"));
        }

        let dir = std::env::temp_dir().join(DOWNLOAD_DIR);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
        // The file name comes from the parsed version, never from the server.
        let path = dir.join(format!("AudioRouter_{version}{SETUP_SUFFIX}"));
        let part = dir.join(format!("AudioRouter_{version}{SETUP_SUFFIX}.part"));

        let mut response = client
            .get(url)
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|e| e.to_string())?;
        let total = response.content_length().unwrap_or(asset.size).max(1);

        let mut file = fs::File::create(&part).map_err(|e| format!("create {}: {e}", part.display()))?;
        let mut hasher = Sha256::new();
        let mut received: u64 = 0;
        let mut last_pct: i64 = -1;
        while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
            file.write_all(&chunk).map_err(|e| format!("write {}: {e}", part.display()))?;
            hasher.update(&chunk);
            received += chunk.len() as u64;
            let pct = (received.saturating_mul(100) / total).min(100) as i64;
            if pct != last_pct {
                last_pct = pct;
                self.modify(|g| g.view.downloaded_pct = Some(pct as f32));
            }
        }
        file.flush().map_err(|e| format!("write {}: {e}", part.display()))?;
        drop(file);

        let verified = verify_download(received, &hasher.finalize(), asset);
        if let Err(detail) = verified {
            let _ = fs::remove_file(&part);
            return Err(detail);
        }
        fs::rename(&part, &path).map_err(|e| format!("rename {}: {e}", part.display()))?;
        Ok(path)
    }

    /// Installs the downloaded update. On success this process ends: the installer replaces
    /// Audio Router and starts it again. Blocking: call it off the main thread.
    pub fn install(&self, resume_listen_together: bool) -> Result<(), String> {
        let pending = {
            let mut g = self.lock();
            if g.busy {
                return Err("Audio Router is still checking for updates. Try again in a moment.".into());
            }
            let Some(pending) = g.pending.clone().filter(|p| p.path.is_file()) else {
                g.pending = None;
                return Err("No update is ready to install.".into());
            };
            g.busy = true;
            g.view.status = UpdateStatus::Installing;
            pending
        };
        self.publish();

        let marker = RestartMarker {
            from_version: self.view().current_version,
            resume_listen_together,
            at_unix_ms: now_unix_ms(),
        };
        let _ = write_restart_marker(&self.config_dir, &marker);

        // Puts Windows audio back and runs the usual Tauri cleanup before the installer starts
        // (its first step closes any running Audio Router).
        (self.before_exit)();
        if launch_installer(&pending.path).is_ok() {
            std::process::exit(0);
        }
        // The router has already shut down, so this instance cannot carry on: start a fresh
        // one (it turns Listen Together back on from the marker if it was on).
        self.app.restart();
    }

    pub fn set_auto_check(&self, on: bool) -> Result<(), String> {
        self.modify(|g| g.view.auto_check = on);
        save_settings(
            &self.config_dir,
            &UpdateSettings {
                check_for_updates: on,
            },
        )
        .map_err(|e| format!("Could not save the update setting: {e}"))
    }

    pub fn dismiss_updated_notice(&self) {
        self.modify(|g| g.view.updated_to = None);
    }

    /// Reads and deletes the marker an update restart left. Returns `true` when Listen
    /// Together was on before the update and should be turned back on.
    pub fn take_restart_marker(&self) -> bool {
        let path = self.config_dir.join(RESTART_MARKER_FILE);
        let Ok(text) = fs::read_to_string(&path) else {
            return false;
        };
        let _ = fs::remove_file(&path);
        let Ok(marker) = serde_json::from_str::<RestartMarker>(&text) else {
            return false;
        };
        let current = self.view().current_version;
        let (resume, updated_to) = evaluate_restart_marker(&marker, now_unix_ms(), &current);
        if updated_to.is_some() {
            self.modify(|g| g.view.updated_to = updated_to);
        }
        resume
    }
}

/// What a restart marker means for this start: (turn Listen Together back on, version that
/// was just installed).
fn evaluate_restart_marker(
    marker: &RestartMarker,
    now_ms: u64,
    current_version: &str,
) -> (bool, Option<String>) {
    let age = now_ms.saturating_sub(marker.at_unix_ms);
    if age > RESTART_MARKER_MAX_AGE_MS {
        return (false, None);
    }
    let updated_to =
        (marker.from_version != current_version).then(|| current_version.to_string());
    (marker.resume_listen_together, updated_to)
}

/// The latest release, as far as updates care.
#[derive(Debug, Clone, PartialEq)]
struct Release {
    version: semver::Version,
    notes: Option<String>,
    /// Missing if the release has no x64 installer.
    setup: Option<SetupAsset>,
}

#[derive(Debug, Clone, PartialEq)]
struct SetupAsset {
    url: String,
    size: u64,
    /// Lowercase hex, from the `digest` GitHub computes for every release asset.
    sha256: Option<String>,
}

#[derive(Deserialize)]
struct ReleaseJson {
    tag_name: String,
    body: Option<String>,
    #[serde(default)]
    assets: Vec<AssetJson>,
}

#[derive(Deserialize)]
struct AssetJson {
    name: String,
    browser_download_url: String,
    size: u64,
    digest: Option<String>,
}

/// Parses a GitHub "latest release" answer.
fn parse_release(json: &str) -> Result<Release, String> {
    let raw: ReleaseJson =
        serde_json::from_str(json).map_err(|e| format!("unexpected answer from GitHub: {e}"))?;
    let tag = raw.tag_name.trim();
    let tag = tag.strip_prefix(['v', 'V']).unwrap_or(tag);
    let version = semver::Version::parse(tag)
        .map_err(|e| format!("release tag {:?} is not a version: {e}", raw.tag_name))?;
    let setup = raw
        .assets
        .into_iter()
        .find(|a| a.name.ends_with(SETUP_SUFFIX))
        .map(|a| SetupAsset {
            url: a.browser_download_url,
            size: a.size,
            sha256: a.digest.as_deref().and_then(parse_sha256_digest),
        });
    let notes = raw.body.map(|b| b.trim().to_string()).filter(|b| !b.is_empty());
    Ok(Release { version, notes, setup })
}

/// `sha256:<64 hex digits>` → lowercase hex. Other algorithms are ignored.
fn parse_sha256_digest(digest: &str) -> Option<String> {
    let hex = digest.strip_prefix("sha256:")?;
    (hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then(|| hex.to_ascii_lowercase())
}

fn is_newer(candidate: &semver::Version, current: &str) -> bool {
    match semver::Version::parse(current) {
        Ok(current) => *candidate > current,
        Err(_) => false,
    }
}

/// HTTPS anywhere; plain HTTP only to this computer (local tests).
fn is_allowed_url(url: &reqwest::Url) -> bool {
    match url.scheme() {
        "https" => true,
        "http" => matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")),
        _ => false,
    }
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn verify_download(received: u64, sha256: &[u8], asset: &SetupAsset) -> Result<(), String> {
    if received != asset.size {
        return Err(format!(
            "the download is incomplete ({received} of {} bytes)",
            asset.size
        ));
    }
    if let Some(expected) = &asset.sha256 {
        let actual = to_hex(sha256);
        if &actual != expected {
            return Err(format!(
                "the downloaded file is damaged (SHA-256 {actual}, expected {expected})"
            ));
        }
    }
    Ok(())
}

fn http_client(current_version: &str) -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(format!("AudioRouter/{current_version}"))
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        // GitHub sends downloads to another host; never follow a redirect to plain HTTP.
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 10 {
                attempt.error("too many redirects")
            } else if is_allowed_url(attempt.url()) {
                attempt.follow()
            } else {
                attempt.error("refused a redirect that is not HTTPS")
            }
        }))
        .build()
}

/// Asks GitHub for the latest release. `None` when the project has no release yet.
async fn fetch_latest_release(client: &reqwest::Client) -> Result<Option<Release>, Failure> {
    let endpoint = std::env::var(UPDATE_URL_ENV)
        .ok()
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| RELEASES_API.to_string());
    let url = reqwest::Url::parse(&endpoint).map_err(|e| Failure::new(CHECK_FAILED, e))?;
    if !is_allowed_url(&url) {
        return Err(Failure::new(CHECK_FAILED, format!("refused update URL {url}")));
    }
    let response = client
        .get(url)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .timeout(API_TIMEOUT)
        .send()
        .await
        .map_err(|e| Failure::new(CHECK_FAILED, e))?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let response = response
        .error_for_status()
        .map_err(|e| Failure::new(CHECK_FAILED, e))?;
    let text = response.text().await.map_err(|e| Failure::new(CHECK_FAILED, e))?;
    parse_release(&text)
        .map(Some)
        .map_err(|detail| Failure::new(CHECK_FAILED, detail))
}

/// Starts the installer the way Explorer would (so Windows can ask for elevation if an
/// installer ever needs it).
fn launch_installer(path: &Path) -> Result<(), String> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOW;
    use windows::core::{HSTRING, PCWSTR, w};

    let file = HSTRING::from(path.as_os_str());
    let args = HSTRING::from(INSTALLER_ARGS);
    let result = unsafe { ShellExecuteW(None, w!("open"), &file, &args, PCWSTR::null(), SW_SHOW) };
    let code = result.0 as isize;
    if code <= 32 {
        Err(format!("ShellExecuteW failed with code {code}"))
    } else {
        Ok(())
    }
}

/// The NSIS installer puts `uninstall.exe` next to the app; a portable copy has none.
fn is_installed_copy() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("uninstall.exe").is_file()))
        .unwrap_or(false)
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn load_settings(config_dir: &Path) -> UpdateSettings {
    fs::read_to_string(config_dir.join(SETTINGS_FILE))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_settings(config_dir: &Path, settings: &UpdateSettings) -> std::io::Result<()> {
    fs::create_dir_all(config_dir)?;
    let json = serde_json::to_string_pretty(settings).map_err(std::io::Error::other)?;
    fs::write(config_dir.join(SETTINGS_FILE), json)
}

fn write_restart_marker(config_dir: &Path, marker: &RestartMarker) -> std::io::Result<()> {
    fs::create_dir_all(config_dir)?;
    let json = serde_json::to_string(marker).map_err(std::io::Error::other)?;
    fs::write(config_dir.join(RESTART_MARKER_FILE), json)
}

#[cfg(test)]
fn remove_restart_marker(config_dir: &Path) {
    let _ = fs::remove_file(config_dir.join(RESTART_MARKER_FILE));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marker(from: &str, resume: bool, at: u64) -> RestartMarker {
        RestartMarker {
            from_version: from.to_string(),
            resume_listen_together: resume,
            at_unix_ms: at,
        }
    }

    #[test]
    fn fresh_marker_after_update_resumes_and_reports_new_version() {
        let m = marker("0.1.0", true, 1_000_000);
        let (resume, updated) = evaluate_restart_marker(&m, 1_000_000 + 30_000, "0.1.1");
        assert!(resume);
        assert_eq!(updated.as_deref(), Some("0.1.1"));
    }

    #[test]
    fn same_version_marker_resumes_without_update_notice() {
        let m = marker("0.1.0", true, 1_000_000);
        let (resume, updated) = evaluate_restart_marker(&m, 1_000_000 + 5_000, "0.1.0");
        assert!(resume);
        assert_eq!(updated, None);
    }

    #[test]
    fn stale_marker_is_ignored() {
        let m = marker("0.1.0", true, 1_000_000);
        let later = 1_000_000 + RESTART_MARKER_MAX_AGE_MS + 1;
        assert_eq!(evaluate_restart_marker(&m, later, "0.1.1"), (false, None));
    }

    #[test]
    fn settings_default_to_automatic_checks() {
        let parsed: UpdateSettings = serde_json::from_str("{}").unwrap();
        assert!(parsed.check_for_updates);
        let off: UpdateSettings = serde_json::from_str(r#"{"checkForUpdates":false}"#).unwrap();
        assert!(!off.check_for_updates);
    }

    #[test]
    fn settings_and_marker_round_trip_on_disk() {
        let dir = std::env::temp_dir().join(format!("ar-updates-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        assert!(load_settings(&dir).check_for_updates);
        save_settings(&dir, &UpdateSettings { check_for_updates: false }).unwrap();
        assert!(!load_settings(&dir).check_for_updates);

        let m = marker("0.1.0", false, 42);
        write_restart_marker(&dir, &m).unwrap();
        let text = fs::read_to_string(dir.join(RESTART_MARKER_FILE)).unwrap();
        assert_eq!(serde_json::from_str::<RestartMarker>(&text).unwrap(), m);
        remove_restart_marker(&dir);
        assert!(!dir.join(RESTART_MARKER_FILE).exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_view_serializes_in_camel_case() {
        let view = UpdateView {
            status: UpdateStatus::UpToDate,
            current_version: "0.1.0".into(),
            version: None,
            notes: None,
            downloaded_pct: None,
            error: None,
            error_detail: None,
            last_checked_unix_ms: Some(1),
            auto_check: true,
            can_install: false,
            updated_to: None,
        };
        let json = serde_json::to_string(&view).unwrap();
        assert!(json.contains("\"status\":\"upToDate\""), "{json}");
        assert!(json.contains("\"currentVersion\":\"0.1.0\""), "{json}");
        assert!(json.contains("\"lastCheckedUnixMs\":1"), "{json}");
        assert!(json.contains("\"canInstall\":false"), "{json}");
    }

    const DIGEST: &str = "852e5cfc83cd7207d00ea3db304c0edebb9fac3b5d3c02691576bc0fb8962d9f";

    fn release_json(tag: &str, assets: &str) -> String {
        format!(r#"{{"tag_name":"{tag}","body":"  Fixes.  ","draft":false,"assets":[{assets}]}}"#)
    }

    fn asset_json(name: &str, digest: &str) -> String {
        format!(
            r#"{{"name":"{name}","browser_download_url":"https://github.com/o/r/releases/download/v1/{name}","size":3855750,"digest":{digest}}}"#
        )
    }

    #[test]
    fn release_picks_the_x64_installer_and_its_digest() {
        let assets = [
            asset_json("AudioRouter_0.2.0_x64-portable.exe", "null"),
            asset_json("AudioRouter_0.2.0_x64-setup.exe", &format!("\"sha256:{}\"", DIGEST.to_uppercase())),
        ]
        .join(",");
        let r = parse_release(&release_json("v0.2.0", &assets)).unwrap();
        assert_eq!(r.version, semver::Version::new(0, 2, 0));
        assert_eq!(r.notes.as_deref(), Some("Fixes."));
        let setup = r.setup.unwrap();
        assert!(setup.url.ends_with("AudioRouter_0.2.0_x64-setup.exe"));
        assert_eq!(setup.size, 3855750);
        assert_eq!(setup.sha256.as_deref(), Some(DIGEST));
    }

    #[test]
    fn release_without_installer_or_digest_still_parses() {
        let r = parse_release(&release_json("0.3.1", &asset_json("notes.txt", "null"))).unwrap();
        assert_eq!(r.version, semver::Version::new(0, 3, 1));
        assert_eq!(r.setup, None);

        let r = parse_release(&release_json("v0.3.1", &asset_json("A_0.3.1_x64-setup.exe", "null"))).unwrap();
        assert_eq!(r.setup.unwrap().sha256, None);
    }

    #[test]
    fn bad_release_tag_is_an_error() {
        assert!(parse_release(&release_json("latest", "")).is_err());
        assert!(parse_release("not json").is_err());
    }

    #[test]
    fn digest_must_be_sha256_hex() {
        assert_eq!(parse_sha256_digest(&format!("sha256:{DIGEST}")).as_deref(), Some(DIGEST));
        assert_eq!(parse_sha256_digest(&format!("sha512:{DIGEST}")), None);
        assert_eq!(parse_sha256_digest("sha256:1234"), None);
        assert_eq!(parse_sha256_digest(&format!("sha256:{}zz", &DIGEST[..62])), None);
    }

    #[test]
    fn only_strictly_newer_versions_count() {
        let v = |s: &str| semver::Version::parse(s).unwrap();
        assert!(is_newer(&v("0.1.1"), "0.1.0"));
        assert!(is_newer(&v("0.10.0"), "0.9.9"));
        assert!(is_newer(&v("1.0.0"), "0.99.0"));
        assert!(!is_newer(&v("0.1.0"), "0.1.0"));
        assert!(!is_newer(&v("0.0.9"), "0.1.0"));
        assert!(!is_newer(&v("0.2.0"), "not a version"));
    }

    #[test]
    fn only_https_or_local_http_urls_are_allowed() {
        let ok = |s: &str| is_allowed_url(&reqwest::Url::parse(s).unwrap());
        assert!(ok("https://github.com/x"));
        assert!(ok("https://release-assets.githubusercontent.com/x"));
        assert!(ok("http://127.0.0.1:8765/x"));
        assert!(ok("http://localhost:8765/x"));
        assert!(!ok("http://github.com/x"));
        assert!(!ok("http://127.0.0.2/x"));
        assert!(!ok("ftp://github.com/x"));
        assert!(!ok("file:///C:/x.exe"));
    }

    #[test]
    fn download_is_checked_for_size_and_sha256() {
        let data = b"hello";
        let hash = Sha256::digest(data);
        let expected = to_hex(&hash);
        assert_eq!(expected, "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824");
        let asset = SetupAsset {
            url: "https://github.com/x".into(),
            size: 5,
            sha256: Some(expected),
        };
        assert!(verify_download(5, &hash, &asset).is_ok());
        assert!(verify_download(4, &hash, &asset).is_err());
        assert!(verify_download(5, &Sha256::digest(b"hellO"), &asset).is_err());
        let no_digest = SetupAsset { sha256: None, ..asset };
        assert!(verify_download(5, &Sha256::digest(b"hellO"), &no_digest).is_ok());
    }
}
