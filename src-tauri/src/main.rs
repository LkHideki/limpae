mod cmd_apps;
mod cmd_cleanup;
mod cmd_clutter;
mod cmd_health;
mod cmd_lens;
mod cmd_perf;
mod cmd_security;
mod cmd_simulate;
mod commands;
mod dto;
mod lifecycle;
mod quicklook;
mod registry;
mod state;
mod tray;

use std::sync::Arc;

use tauri::plugin::TauriPlugin;
use tauri::{Manager, RunEvent, Runtime, WindowEvent};

use state::AppState;

/// The bundled UI only: `tauri://localhost` on macOS, `http(s)://tauri.localhost` elsewhere. Nothing in the UI links
/// out, so any other navigation means foreign content would gain the whole command set.
fn allowed_navigation(url: &tauri::Url) -> bool {
    match url.scheme() {
        "tauri" => url.host_str() == Some("localhost"),
        "http" | "https" => url.host_str() == Some("tauri.localhost"),
        _ => false,
    }
}

fn navigation_guard<R: Runtime>() -> TauriPlugin<R> {
    tauri::plugin::Builder::new("navigation-guard").on_navigation(|_, url| allowed_navigation(url)).build()
}

fn main() {
    let state = match AppState::new() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };

    let app = tauri::Builder::default()
        .plugin(navigation_guard())
        .manage(Arc::new(state))
        .manage(tray::TrayState::default())
        .manage(lifecycle::Lifecycle::default())
        .setup(|app| {
            tray::apply(app.handle());
            tray::start_timer(app.handle());
            Ok(())
        })
        // With the menu bar extra on, closing the window only hides it (the app keeps living in the menu bar and
        // the Dock icon stays); `lifecycle` frees the webview if it stays hidden. Without the extra, closing quits
        // as before.
        .on_window_event(|window, event| {
            if window.label() != "main" {
                return;
            }
            match event {
                WindowEvent::CloseRequested { api, .. } if tray::menu_bar_enabled(window.app_handle()) => {
                    api.prevent_close();
                    // A visible Quick Look panel would count as a visible window and swallow the Dock's Reopen.
                    quicklook::close(window.app_handle());
                    let _ = window.hide();
                    lifecycle::on_hidden(window.app_handle());
                }
                WindowEvent::Destroyed => lifecycle::on_destroyed(window.app_handle()),
                _ => {}
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::disk_overview,
            commands::sidebar_vibrancy,
            commands::scan_junk,
            commands::scan_trash,
            commands::scan_large,
            commands::list_apps,
            commands::app_icon,
            commands::app_leftovers,
            commands::remove,
            commands::uninstall,
            commands::cancel_scan,
            lifecycle::ui_busy,
            lifecycle::ui_ready,
            commands::reveal,
            commands::open_app,
            commands::reveal_log,
            commands::open_fda_settings,
            commands::relaunch,
            cmd_simulate::simulate_removal,
            cmd_simulate::reveal_report,
            commands::get_settings,
            commands::set_settings,
            commands::ignore_item,
            commands::list_ignored,
            commands::unignore,
            commands::ignore_folder,
            commands::trash_history,
            commands::restore_trashed,
            cmd_cleanup::quick_look,
            cmd_cleanup::quick_look_close,
            cmd_clutter::clutter_locations,
            cmd_clutter::scan_duplicates,
            cmd_clutter::scan_download_dups,
            cmd_clutter::scan_similar,
            cmd_clutter::scan_downloads,
            cmd_clutter::scan_large_at,
            cmd_clutter::thumb,
            cmd_apps::apps_overview,
            cmd_apps::app_meta,
            cmd_apps::open_update,
            cmd_lens::lens_roots,
            cmd_lens::lens_scan,
            cmd_lens::lens_children,
            cmd_lens::lens_large,
            cmd_lens::lens_duplicates,
            cmd_lens::lens_similar,
            cmd_lens::lens_downloads,
            cmd_lens::lens_distribution,
            cmd_lens::lens_select_review,
            cmd_lens::lens_icon,
            cmd_lens::lens_reveal,
            cmd_lens::lens_quicklook,
            cmd_lens::cloud_scan,
            cmd_lens::cloud_evict,
            cmd_lens::cloud_optimize_status,
            cmd_health::health,
            cmd_health::activity,
            cmd_health::mark_smart_care,
            cmd_security::security_checks,
            cmd_security::open_security_fix,
            cmd_security::tcc_permissions,
            cmd_security::tcc_revoke,
            cmd_security::privacy_scan,
            cmd_security::privacy_remove,
            cmd_perf::perf_scan,
            cmd_perf::perf_monitor,
            cmd_perf::perf_icon,
            cmd_perf::agent_toggle,
            cmd_perf::agent_remove,
            cmd_perf::login_item_remove,
            cmd_perf::tm_thin,
        ])
        .build(tauri::generate_context!())
        .expect("erro ao iniciar o Limpae");

    app.run(|app, event| match event {
        // Clicking the Dock icon while the window is hidden (or destroyed by `lifecycle`) brings it back.
        // Dock click: bring the main window back when it is hidden or destroyed, even if another window (Quick Look)
        // is still visible.
        RunEvent::Reopen { .. } if !app.get_webview_window("main").is_some_and(|w| w.is_visible().unwrap_or(false)) => {
            tray::show_main(app, None)
        }
        // Destroying the last window must not end the process while the menu bar extra lives on. `code: None` is
        // the "no windows left" case; explicit quits (menu, relaunch) carry a code and go through.
        RunEvent::ExitRequested { code: None, api, .. } if tray::menu_bar_enabled(app) => api.prevent_exit(),
        _ => {}
    });
}

#[cfg(test)]
mod tests {
    use super::allowed_navigation;

    #[test]
    fn only_the_bundled_ui_may_load() {
        for ok in ["tauri://localhost/", "tauri://localhost/index.html#nav=apps", "https://tauri.localhost/x"] {
            assert!(allowed_navigation(&ok.parse().unwrap()), "{ok}");
        }
        for bad in ["https://example.com/", "tauri://evil/", "file:///etc/passwd", "data:text/html,x", "about:blank"] {
            assert!(!allowed_navigation(&bad.parse().unwrap()), "{bad}");
        }
    }
}
