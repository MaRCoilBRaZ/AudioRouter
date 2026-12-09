use std::path::PathBuf;
use std::sync::Arc;

use ar_router::{Phase, Router, RouterOptions, RouterState};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, RunEvent, State, WindowEvent};
use tauri_plugin_opener::OpenerExt;

const TRAY_OFF_PNG: &[u8] = include_bytes!("../icons/tray-off.png");
const TRAY_ON_PNG: &[u8] = include_bytes!("../icons/tray-on.png");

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

struct TrayController {
    tray: TrayIcon,
    toggle_item: MenuItem<tauri::Wry>,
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
}

struct AppState {
    router: Result<Router, String>,
    config_dir: PathBuf,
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

async fn run_blocking_router<F>(router: Router, op: F) -> Result<(), String>
where
    F: FnOnce(&Router) -> anyhow::Result<()> + Send + 'static,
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

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main_window(app);
        }))
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let icon_off = Image::from_bytes(TRAY_OFF_PNG)?.to_owned();
            let icon_on = Image::from_bytes(TRAY_ON_PNG)?.to_owned();

            let toggle_item =
                MenuItem::with_id(app, "toggle", "Turn Listen Together on", true, None::<&str>)?;
            let separator = PredefinedMenuItem::separator(app)?;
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
                    "quit" => {
                        if let Ok(router) = &app.state::<AppState>().router {
                            let _ = router.shutdown();
                        }
                        app.exit(0);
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
                toggle_item,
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

            app.manage(AppState { router, config_dir });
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
            set_master_volume,
            set_master_muted,
            set_guard_comms_mic,
            set_hide_cable_when_off,
            test_device,
            set_metronome,
            dismiss_notice,
            set_windows_default,
            open_config_dir,
            app_info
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
