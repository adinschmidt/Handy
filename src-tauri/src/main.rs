// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use clap::Parser;
use handy_app_lib::CliArgs;

fn main() {
    // Let users pick GTK's display backend even inside the AppImage, whose
    // launch hook forces GDK_BACKEND=x11 over the user's own value (#1729,
    // #2034; hook workaround for tauri-apps/tauri#8541). Runs first so GTK
    // never sees the forced value.
    #[cfg(target_os = "linux")]
    {
        clear_inherited_appimage_env();
        let gdk_wayland = select_gdk_backend();

        // On Wayland the DMA-BUF renderer stays on: without it the transparent
        // overlay only repaints its damaged regions (seen on KDE), so the card
        // vanishes around the waveform. X11 keeps the crash workaround for
        // tauri-apps/tauri#9394, chosen by WebKitGTK version. An explicit
        // value always wins.
        if !gdk_wayland {
            handy_app_lib::webkit_renderer::apply();
        }
    }

    #[cfg(target_os = "windows")]
    {
        // Avoid overlay/capture layer crashes (#2049). Set before backend
        // initialization, preserving user overrides.
        if std::env::var_os("VK_LOADER_LAYERS_DISABLE").is_none()
            && !handy_app_lib::env_flag_enabled("HANDY_KEEP_VULKAN_IMPLICIT_LAYERS")
        {
            std::env::set_var("VK_LOADER_LAYERS_DISABLE", "~implicit~");
        }
    }

    #[cfg(target_os = "linux")]
    handy_app_lib::disable_gamescope_wsi_layer();

    // Transcription worker: runs transcribe.cpp in isolation and never touches
    // Tauri, the CLI, or single-instance handling. Checked after the env setup
    // above so the worker inherits it (e.g. the Vulkan layer opt-out).
    if handy_app_lib::engine_supervisor::is_worker_invocation() {
        std::process::exit(handy_app_lib::engine_supervisor::run_worker());
    }

    let cli_args = CliArgs::parse();
    handy_app_lib::run(cli_args)
}

/// Drops `APPIMAGE`/`APPDIR` inherited from another AppImage (e.g. a terminal
/// inside an AppImage-packaged editor launching a dev build). The autostart
/// plugin writes `APPIMAGE` into the login entry, so a stale value makes login
/// launch the other app instead of Handy.
#[cfg(target_os = "linux")]
fn clear_inherited_appimage_env() {
    let inside_own_appimage = match (std::env::var_os("APPDIR"), std::env::current_exe()) {
        (Some(appdir), Ok(exe)) => exe.starts_with(appdir),
        _ => false,
    };
    if !inside_own_appimage {
        std::env::remove_var("APPIMAGE");
        std::env::remove_var("APPDIR");
    }
}

/// Prefers GTK's native Wayland backend on Wayland sessions, so the overlay is
/// a layer-shell surface placed by the compositor. The AppImage's GTK hook
/// exports `GDK_BACKEND=x11` unconditionally, so inside an AppImage that value
/// is treated as the hook's rather than the user's; `HANDY_GDK_BACKEND` sets the
/// backend explicitly (e.g. `x11` to opt out). Must run before GTK initializes.
/// Returns whether GTK will use Wayland.
#[cfg(target_os = "linux")]
fn select_gdk_backend() -> bool {
    if std::env::var("HANDY_GDK_BACKEND").is_ok_and(|backend| !backend.trim().is_empty()) {
        handy_app_lib::apply_handy_gdk_backend();
    } else if std::env::var_os("APPIMAGE").is_some()
        && std::env::var_os("WAYLAND_DISPLAY").is_some()
        && std::env::var("GDK_BACKEND").as_deref() == Ok("x11")
    {
        std::env::set_var("GDK_BACKEND", "wayland");
    }

    std::env::var_os("WAYLAND_DISPLAY").is_some()
        && std::env::var("GDK_BACKEND").map_or(true, |backend| backend.starts_with("wayland"))
}
