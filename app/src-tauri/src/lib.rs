mod instance;
mod updates;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ar_router::{Phase, Router, RouterOptions, RouterState, SoundSettings};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, RunEvent, State, WindowEvent, Wry};
use tauri_plugin_opener::OpenerExt;

use crate::updates::{UpdateStatus, UpdateView, Updates};

const TRAY_OFF_PNG: &[u8] = include_bytes!("../icons/tray-off.png");
const TRAY_ON_PNG: &[u8] = include_bytes!("../icons/tray-on.png");
/// Position of the "Restart to update" item in the tray menu, below the toggle and separator.
const TRAY_UPDATE_ITEM_POS: usize = 2;

struct TrayPresentation {
    is_on_icon: bool,
    tooltip: String,
    toggle_label: &'static str,
    toggle_enabled: bool,
}

fn tray_presentation(state: &RouterState) -> TrayPresentation {
    match state.phase {
        Phase::On => TrayPresentation {
            is_on_icon: true,
            tooltip: format!(
                "Audio Router — Listen Together on ({} of {})",
                state.streaming, state.included
            ),
            toggle_label: "Turn Listen Together off",
            toggle_enabled: true,
        },
        Phase::Starting => TrayPresentation {
            is_on_icon: true,
            tooltip: "Audio Router — Starting Listen Together…".to_string(),
            toggle_label: "Turn Listen Together off",
            toggle_enabled: false,
        },
        Phase::Stopping => TrayPresentation {
            is_on_icon: false,
            tooltip: "Audio Router — Stopping Listen Together…".to_string(),
            toggle_label: "Turn Listen Together on",
            toggle_enabled: false,
        },
        Phase::Off => TrayPresentation {
            is_on_icon: false,
            tooltip: "Audio Router — Listen Together off".to_string(),
            toggle_label: "Turn Listen Together on",
            toggle_enabled: true,
        },
    }
}

/// Label of the tray item that installs a downloaded update, or `None` to hide the item.
fn tray_update_label(view: &UpdateView) -> Option<String> {
    (view.status == UpdateStatus::Ready).then(|| match &view.version {
        Some(version) => format!("Restart to update to {version}"),
        None => "Restart to update".to_string(),
    })
}

struct TrayController {
    tray: TrayIcon,
    menu: Menu<Wry>,
    toggle_item: MenuItem<Wry>,
    update_item: MenuItem<Wry>,
    update_item_shown: AtomicBool,
    icon_off: Image<'static>,
    icon_on: Image<'static>,
}

impl TrayController {
    fn update(&self, state: &RouterState) {
        let pres = tray_presentation(state);
        let icon = if pres.is_on_icon {
            &self.icon_on
        } else {
            &self.icon_off
        };

        let _ = self.tray.set_icon(Some(icon.clone()));
        let _ = self.tray.set_tooltip(Some(pres.tooltip));
        let _ = self.toggle_item.set_text(pres.toggle_label);
        let _ = self.toggle_item.set_enabled(pres.toggle_enabled);
    }

    /// Shows the "Restart to update" item while an update is ready. Main thread only.
    fn update_updates(&self, view: &UpdateView) {
        match tray_update_label(view) {
            Some(label) => {
                let _ = self.update_item.set_text(label);
                if !self.update_item_shown.swap(true, Ordering::AcqRel) {
                    let _ = self.menu.insert(&self.update_item, TRAY_UPDATE_ITEM_POS);
                }
            }
            None => {
                if self.update_item_shown.swap(false, Ordering::AcqRel) {
                    let _ = self.menu.remove(&self.update_item);
                }
            }
        }
    }
}

struct AppState {
    router: Result<Router, String>,
    config_dir: PathBuf,
}

/// Runs the commands the installer passes (`--quit`, `--uninstall-cleanup`) without opening
/// the app. Returns the exit code, or `None` to start Audio Router normally.
pub fn installer_command() -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |flag: &str| args.iter().any(|a| a == flag);

    let quit = has(instance::QUIT_ARG);
    let cleanup = has(instance::UNINSTALL_CLEANUP_ARG);
    if quit || cleanup {
        if let Ok(exe) = std::env::current_exe() {
            instance::quit_running_instance(&exe);
        }
        if cleanup && let Err(err) = ar_router::release_for_uninstall(resolve_config_dir()) {
            eprintln!("Audio Router uninstall cleanup failed: {err:#}");
            return Some(1);
        }
        return Some(0);
    }
    // Nothing to hand `--forward-quit` to: never open the app for it.
    if has(instance::FORWARD_QUIT_ARG) && instance::running_instance_pid().is_none() {
        return Some(0);
    }
    None
}

/// Quit from the tray (or from the installer): Listen Together off, previous output back.
fn quit_app(app: &AppHandle) {
    if let Some(state) = app.try_state::<AppState>()
        && let Ok(router) = &state.router
    {
        let _ = router.shutdown();
    }
    app.exit(0);
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct AppInfo {
    version: String,
    config_dir: String,
}

fn resolve_config_dir() -> PathBuf {
    match std::env::var_os("AUDIO_ROUTER_CONFIG_DIR") {
        Some(val) if !val.is_empty() => PathBuf::from(val),
        _ => RouterOptions::default().config_dir,
    }
}

fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn router_handle(state: &State<'_, AppState>) -> Result<Router, String> {
    state.router.clone()
}

async fn run_blocking_router<T, F>(router: Router, op: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce(&Router) -> anyhow::Result<T> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(move || op(&router))
        .await
        .map_err(|e| format!("Task failed: {e}"))?
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn get_state(state: State<'_, AppState>) -> Result<RouterState, String> {
    let router = router_handle(&state)?;
    tauri::async_runtime::spawn_blocking(move || router.state())
        .await
        .map_err(|e| format!("Task failed: {e}"))
}

#[tauri::command]
async fn set_enabled(on: bool, state: State<'_, AppState>) -> Result<(), String> {
    let router = router_handle(&state)?;
    run_blocking_router(router, move |r| r.set_enabled(on)).await
}

#[tauri::command]
async fn add_device(device_id: String, state: State<'_, AppState>) -> Result<(), String> {
    let router = router_handle(&state)?;
    run_blocking_router(router, move |r| r.add_device(&device_id)).await
}

#[tauri::command]
async fn remove_device(device_id: String, state: State<'_, AppState>) -> Result<(), String> {
    let router = router_handle(&state)?;
    run_blocking_router(router, move |r| r.remove_device(&device_id)).await
}

#[tauri::command]
async fn set_device_included(
    device_id: String,
    included: bool,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let router = router_handle(&state)?;
    run_blocking_router(router, move |r| r.set_device_included(&device_id, included)).await
}

#[tauri::command]
async fn set_device_volume(
    device_id: String,
    pct: f32,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let router = router_handle(&state)?;
    router.set_device_volume(&device_id, pct);
    Ok(())
}

#[tauri::command]
async fn set_device_muted(
    device_id: String,
    muted: bool,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let router = router_handle(&state)?;
    router.set_device_muted(&device_id, muted);
    Ok(())
}

#[tauri::command]
async fn set_device_offset(
    device_id: String,
    offset_ms: f64,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let router = router_handle(&state)?;
    router.set_device_offset(&device_id, offset_ms);
    Ok(())
}

#[tauri::command]
async fn set_device_sound(
    device_id: String,
    settings: SoundSettings,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let router = router_handle(&state)?;
    router.set_device_sound(&device_id, settings);
    Ok(())
}

#[tauri::command]
async fn apply_sound_profile(
    device_id: String,
    profile_id: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let router = router_handle(&state)?;
    run_blocking_router(router, move |r| r.apply_sound_profile(&device_id, &profile_id)).await
}

#[tauri::command]
async fn revert_device_sound(
    device_id: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let router = router_handle(&state)?;
    run_blocking_router(router, move |r| r.revert_device_sound(&device_id)).await
}

#[tauri::command]
async fn reset_device_sound(
    device_id: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let router = router_handle(&state)?;
    run_blocking_router(router, move |r| r.reset_device_sound(&device_id)).await
}

#[tauri::command]
async fn save_device_sound_to_profile(
    device_id: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let router = router_handle(&state)?;
    run_blocking_router(router, move |r| r.save_device_sound_to_profile(&device_id)).await
}

#[tauri::command]
async fn save_device_sound_as_profile(
    device_id: String,
    name: String,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let router = router_handle(&state)?;
    run_blocking_router(router, move |r| r.save_device_sound_as_profile(&device_id, &name)).await
}

#[tauri::command]
async fn rename_sound_profile(
    profile_id: String,
    name: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let router = router_handle(&state)?;
    run_blocking_router(router, move |r| r.rename_sound_profile(&profile_id, &name)).await
}

#[tauri::command]
async fn duplicate_sound_profile(
    profile_id: String,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let router = router_handle(&state)?;
    run_blocking_router(router, move |r| r.duplicate_sound_profile(&profile_id)).await
}

#[tauri::command]
async fn delete_sound_profile(
    profile_id: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let router = router_handle(&state)?;
    run_blocking_router(router, move |r| r.delete_sound_profile(&profile_id)).await
}

#[tauri::command]
async fn set_master_volume(pct: f32, state: State<'_, AppState>) -> Result<(), String> {
    let router = router_handle(&state)?;
    router.set_master_volume(pct);
    Ok(())
}

#[tauri::command]
async fn set_master_muted(muted: bool, state: State<'_, AppState>) -> Result<(), String> {
    let router = router_handle(&state)?;
    router.set_master_muted(muted);
    Ok(())
}

#[tauri::command]
async fn set_guard_comms_mic(on: bool, state: State<'_, AppState>) -> Result<(), String> {
    let router = router_handle(&state)?;
    router.set_guard_comms_mic(on);
    Ok(())
}

#[tauri::command]
async fn set_hide_cable_when_off(on: bool, state: State<'_, AppState>) -> Result<(), String> {
    let router = router_handle(&state)?;
    router.set_hide_cable_when_off(on);
    Ok(())
}

#[tauri::command]
async fn test_device(device_id: String, state: State<'_, AppState>) -> Result<(), String> {
    let router = router_handle(&state)?;
    run_blocking_router(router, move |r| r.test_device(&device_id)).await
}

#[tauri::command]
async fn set_metronome(on: bool, state: State<'_, AppState>) -> Result<(), String> {
    let router = router_handle(&state)?;
    run_blocking_router(router, move |r| r.set_metronome(on)).await
}

#[tauri::command]
async fn dismiss_notice(notice_id: u64, state: State<'_, AppState>) -> Result<(), String> {
    let router = router_handle(&state)?;
    router.dismiss_notice(notice_id);
    Ok(())
}

#[tauri::command]
async fn set_windows_default(device_id: String, state: State<'_, AppState>) -> Result<(), String> {
    let router = router_handle(&state)?;
    run_blocking_router(router, move |r| r.set_windows_default(&device_id)).await
}

#[tauri::command]
async fn open_config_dir(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("Failed to create data folder: {e}"))?;
        app.opener()
            .open_path(dir.to_string_lossy().as_ref(), None::<&str>)
            .map_err(|e| format!("Failed to open data folder: {e}"))
    })
    .await
    .map_err(|e| format!("Task failed: {e}"))?
}

#[tauri::command]
async fn app_info(app: AppHandle, state: State<'_, AppState>) -> Result<AppInfo, String> {
    Ok(AppInfo {
        version: app.package_info().version.to_string(),
        config_dir: state.config_dir.to_string_lossy().into_owned(),
    })
}

#[tauri::command]
async fn get_update_state(updates: State<'_, Arc<Updates>>) -> Result<UpdateView, String> {
    Ok(updates.view())
}

#[tauri::command]
async fn check_for_updates(updates: State<'_, Arc<Updates>>) -> Result<UpdateView, String> {
    let updates = Arc::clone(&updates);
    Ok(updates.check().await)
}

#[tauri::command]
async fn install_update(
    resume_listen_together: bool,
    updates: State<'_, Arc<Updates>>,
) -> Result<(), String> {
    let updates = Arc::clone(&updates);
    tauri::async_runtime::spawn_blocking(move || updates.install(resume_listen_together))
        .await
        .map_err(|e| format!("Task failed: {e}"))?
}

#[tauri::command]
async fn set_auto_update_check(on: bool, updates: State<'_, Arc<Updates>>) -> Result<(), String> {
    updates.set_auto_check(on)
}

#[tauri::command]
async fn dismiss_update_notice(updates: State<'_, Arc<Updates>>) -> Result<(), String> {
    updates.dismiss_updated_notice();
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            if args.iter().any(|a| a == instance::FORWARD_QUIT_ARG) {
                quit_app(app);
            } else {
                show_main_window(app);
            }
        }))
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            // `--forward-quit` is only for handing over to a running instance; if that one
            // exited in the meantime there is nothing left to do.
            if std::env::args().any(|a| a == instance::FORWARD_QUIT_ARG) {
                std::process::exit(0);
            }

            let icon_off = Image::from_bytes(TRAY_OFF_PNG)?.to_owned();
            let icon_on = Image::from_bytes(TRAY_ON_PNG)?.to_owned();

            let toggle_item =
                MenuItem::with_id(app, "toggle", "Turn Listen Together on", true, None::<&str>)?;
            let separator = PredefinedMenuItem::separator(app)?;
            let update_item = MenuItem::with_id(app, "update", "Restart to update", true, None::<&str>)?;
            let show_item = MenuItem::with_id(app, "show", "Show Audio Router", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Quit Audio Router", true, None::<&str>)?;

            let menu = Menu::with_items(app, &[&toggle_item, &separator, &show_item, &quit_item])?;

            let tray = TrayIconBuilder::with_id("main-tray")
                .icon(icon_off.clone())
                .tooltip("Audio Router — Listen Together off")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "toggle" => {
                        let state = app.state::<AppState>();
                        if let Ok(router) = &state.router {
                            let router = router.clone();
                            let target = !matches!(router.state().phase, Phase::On | Phase::Starting);
                            tauri::async_runtime::spawn_blocking(move || {
                                let _ = router.set_enabled(target);
                            });
                        } else {
                            show_main_window(app);
                        }
                    }
                    "show" => {
                        show_main_window(app);
                    }
                    "update" => {
                        // The window asks first if Listen Together is on.
                        show_main_window(app);
                        let _ = app.emit("update-install-request", ());
                    }
                    "quit" => {
                        quit_app(app);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::DoubleClick {
                        button: MouseButton::Left,
                        ..
                    } = event
                    {
                        show_main_window(tray.app_handle());
                    }
                })
                .build(app)?;

            let tray_ctrl = Arc::new(TrayController {
                tray,
                menu,
                toggle_item,
                update_item,
                update_item_shown: AtomicBool::new(false),
                icon_off,
                icon_on,
            });

            let config_dir = resolve_config_dir();
            let opts = RouterOptions {
                config_dir: config_dir.clone(),
                ..Default::default()
            };

            let app_handle = app.handle().clone();
            let tray_for_cb = Arc::clone(&tray_ctrl);
            let router = Router::start(
                opts,
                Box::new(move |state: &RouterState| {
                    let _ = app_handle.emit("router-state", state);
                    // Tray setters run on the main thread and wait for it. Post the update
                    // instead of waiting: the main thread may itself be waiting for the
                    // router (Quit and app exit call `shutdown`), which would deadlock.
                    let tray = Arc::clone(&tray_for_cb);
                    let state = state.clone();
                    let _ = app_handle.run_on_main_thread(move || tray.update(&state));
                }),
            )
            .map_err(|e| format!("Failed to start Audio Router: {e:#}"));

            if let Ok(ref r) = router {
                let initial = r.state();
                tray_ctrl.update(&initial);
            }

            let router_for_resume = router.as_ref().ok().cloned();
            app.manage(AppState {
                router,
                config_dir: config_dir.clone(),
            });

            let emit_handle = app.handle().clone();
            let tray_for_updates = Arc::clone(&tray_ctrl);
            let exit_handle = app.handle().clone();
            let updates = Updates::new(
                app.handle().clone(),
                config_dir,
                Box::new(move |view: &UpdateView| {
                    let _ = emit_handle.emit("update-state", view);
                    let tray = Arc::clone(&tray_for_updates);
                    let view = view.clone();
                    let _ = emit_handle.run_on_main_thread(move || tray.update_updates(&view));
                }),
                // Right before the installer starts: put Windows audio back, then the usual
                // Tauri cleanup before the process exits.
                Arc::new(move || {
                    if let Some(state) = exit_handle.try_state::<AppState>()
                        && let Ok(router) = &state.router
                    {
                        let _ = router.shutdown();
                    }
                    exit_handle.cleanup_before_exit();
                }),
            );

            // Listen Together was on before an update restart: turn it back on.
            if updates.take_restart_marker()
                && let Some(router) = router_for_resume
            {
                tauri::async_runtime::spawn_blocking(move || {
                    let _ = router.set_enabled(true);
                });
            }
            updates.start_schedule();
            app.manage(updates);
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
            set_enabled,
            add_device,
            remove_device,
            set_device_included,
            set_device_volume,
            set_device_muted,
            set_device_offset,
            set_device_sound,
            apply_sound_profile,
            revert_device_sound,
            reset_device_sound,
            save_device_sound_to_profile,
            save_device_sound_as_profile,
            rename_sound_profile,
            duplicate_sound_profile,
            delete_sound_profile,
            set_master_volume,
            set_master_muted,
            set_guard_comms_mic,
            set_hide_cable_when_off,
            test_device,
            set_metronome,
            dismiss_notice,
            set_windows_default,
            open_config_dir,
            app_info,
            get_update_state,
            check_for_updates,
            install_update,
            set_auto_update_check,
            dismiss_update_notice
        ])
        .build(tauri::generate_context!())
        .expect("error while building Audio Router");

    app.run(|app_handle, event| {
        if let RunEvent::Exit = event {
            if let Ok(router) = &app_handle.state::<AppState>().router {
                let _ = router.shutdown();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use ar_router::{CableStatus, MasterView};

    fn sample_state(phase: Phase, streaming: u32, included: u32) -> RouterState {
        RouterState {
            phase,
            cable: CableStatus::Ready,
            streaming,
            included,
            master: MasterView {
                volume_pct: 64.0,
                db: Some(-6.5),
                muted: false,
                available: true,
            },
            metronome: false,
            devices: vec![],
            available: vec![],
            notices: vec![],
            guard_comms_mic: true,
            hide_cable_when_off: true,
            profiles: vec![],
        }
    }

    #[test]
    fn tray_presentation_matches_phase() {
        let off = tray_presentation(&sample_state(Phase::Off, 0, 3));
        assert!(!off.is_on_icon);
        assert_eq!(off.tooltip, "Audio Router — Listen Together off");
        assert_eq!(off.toggle_label, "Turn Listen Together on");
        assert!(off.toggle_enabled);

        let on = tray_presentation(&sample_state(Phase::On, 2, 3));
        assert!(on.is_on_icon);
        assert_eq!(on.tooltip, "Audio Router — Listen Together on (2 of 3)");
        assert_eq!(on.toggle_label, "Turn Listen Together off");
        assert!(on.toggle_enabled);

        let starting = tray_presentation(&sample_state(Phase::Starting, 0, 3));
        assert!(starting.is_on_icon);
        assert!(!starting.toggle_enabled);

        let stopping = tray_presentation(&sample_state(Phase::Stopping, 0, 3));
        assert!(!stopping.is_on_icon);
        assert!(!stopping.toggle_enabled);
    }

    fn update_view(status: UpdateStatus, version: Option<&str>) -> UpdateView {
        UpdateView {
            status,
            current_version: "0.1.0".to_string(),
            version: version.map(str::to_string),
            notes: None,
            downloaded_pct: None,
            error: None,
            error_detail: None,
            last_checked_unix_ms: None,
            auto_check: true,
            can_install: true,
            updated_to: None,
        }
    }

    #[test]
    fn tray_update_item_only_while_an_update_is_ready() {
        assert_eq!(
            tray_update_label(&update_view(UpdateStatus::Ready, Some("0.1.1"))).as_deref(),
            Some("Restart to update to 0.1.1")
        );
        assert_eq!(
            tray_update_label(&update_view(UpdateStatus::Ready, None)).as_deref(),
            Some("Restart to update")
        );
        for status in [
            UpdateStatus::Idle,
            UpdateStatus::Checking,
            UpdateStatus::Downloading,
            UpdateStatus::Available,
            UpdateStatus::Installing,
            UpdateStatus::Error,
        ] {
            assert_eq!(tray_update_label(&update_view(status, Some("0.1.1"))), None);
        }
    }

    #[test]
    fn app_info_serializes_camel_case() {
        let info = AppInfo {
            version: "0.1.0".to_string(),
            config_dir: "C:\\AudioRouter".to_string(),
        };
        let json = serde_json::to_string(&info).unwrap();
        assert!(json.contains("\"version\":\"0.1.0\""));
        assert!(json.contains("\"configDir\":\"C:\\\\AudioRouter\""));
    }
}
