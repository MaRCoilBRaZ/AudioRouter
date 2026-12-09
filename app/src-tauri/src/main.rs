// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // `--quit` and `--uninstall-cleanup` come from the installer and must not open the app.
    if let Some(code) = audio_router_lib::installer_command() {
        std::process::exit(code);
    }
    audio_router_lib::run();
}
