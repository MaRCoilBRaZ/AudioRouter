//! Updates from GitHub Releases with tauri-plugin-updater.
//!
//! Audio Router checks 15 s after it starts and then once a day (if the user leaves automatic
//! checks on), downloads a new version in the background and offers "Restart to update". The
//! update runs the NSIS installer in passive mode, which starts Audio Router again when done.
//! A portable copy (no `uninstall.exe` next to the exe) cannot update itself: it only says a
//! new version is available and links to the release.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::AppHandle;
use tauri_plugin_updater::{Update, UpdaterExt};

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

#[derive(Clone)]
struct Pending {
    update: Update,
    bytes: Arc<Vec<u8>>,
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
    before_exit_ran: Arc<AtomicBool>,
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
            before_exit_ran: Arc::new(AtomicBool::new(false)),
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
        let before_exit = Arc::clone(&self.before_exit);
        let ran = Arc::clone(&self.before_exit_ran);
        let updater = self
            .app
            .updater_builder()
            .on_before_exit(move || {
                ran.store(true, Ordering::SeqCst);
                before_exit();
            })
            .build()
            .map_err(|e| Failure::new(CHECK_FAILED, e))?;

        let found = updater
            .check()
            .await
            .map_err(|e| Failure::new(CHECK_FAILED, e))?;

        let Some(update) = found else {
            self.modify(|g| {
                g.pending = None;
                g.view.status = UpdateStatus::UpToDate;
                g.view.version = None;
                g.view.notes = None;
                g.view.downloaded_pct = None;
            });
            return Ok(());
        };

        let version = update.version.clone();
        let can_install = {
            let mut g = self.lock();
            g.view.version = Some(version.clone());
            g.view.notes = update.body.clone();
            if g
                .pending
                .as_ref()
                .is_some_and(|p| p.update.version == version)
            {
                g.view.status = UpdateStatus::Ready;
                None
            } else if g.view.can_install {
                g.pending = None;
                g.view.status = UpdateStatus::Downloading;
                g.view.downloaded_pct = Some(0.0);
                Some(true)
            } else {
                g.view.status = UpdateStatus::Available;
                Some(false)
            }
        };
        self.publish();
        if can_install != Some(true) {
            return Ok(());
        }

        let mut received: u64 = 0;
        let mut last_pct: i64 = -1;
        let bytes = update
            .download(
                |chunk, total| {
                    received += chunk as u64;
                    if let Some(total) = total.filter(|t| *t > 0) {
                        let pct = (received.saturating_mul(100) / total).min(100) as i64;
                        if pct != last_pct {
                            last_pct = pct;
                            self.modify(|g| g.view.downloaded_pct = Some(pct as f32));
                        }
                    }
                },
                || {},
            )
            .await
            .map_err(|e| {
                Failure::new(
                    format!("Couldn't download Audio Router {version}. Try again later."),
                    e,
                )
            })?;

        self.modify(|g| {
            g.pending = Some(Pending {
                update,
                bytes: Arc::new(bytes),
            });
            g.view.status = UpdateStatus::Ready;
            g.view.downloaded_pct = None;
        });
        Ok(())
    }

    /// Installs the downloaded update. On success this process ends: the installer replaces
    /// Audio Router and starts it again. Blocking: call it off the main thread.
    pub fn install(&self, resume_listen_together: bool) -> Result<(), String> {
        let pending = {
            let mut g = self.lock();
            if g.busy {
                return Err("Audio Router is still checking for updates. Try again in a moment.".into());
            }
            let Some(pending) = g.pending.clone() else {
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

        // On Windows this runs `before_exit`, starts the installer and exits the process.
        let result = pending.update.install(pending.bytes.as_slice());

        if self.before_exit_ran.load(Ordering::SeqCst) {
            // The router has already shut down, so this instance cannot carry on: start a
            // fresh one (it turns Listen Together back on from the marker if it was on).
            self.app.restart();
        }
        remove_restart_marker(&self.config_dir);
        let detail = match result {
            Ok(()) => "the installer did not start".to_string(),
            Err(e) => e.to_string(),
        };
        let msg = "Couldn't install the update.".to_string();
        self.modify(|g| {
            g.busy = false;
            g.view.status = UpdateStatus::Error;
            g.view.error = Some(msg.clone());
            g.view.error_detail = Some(detail.clone());
        });
        Err(format!("{msg} ({detail})"))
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
}
