use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::TrayIconBuilder,
    App, Emitter, Manager,
};

pub fn setup(app: &App) -> tauri::Result<()> {
    let item = |id: &str, text: &str| MenuItem::with_id(app, id, text, true, None::<&str>);
    let open = item("open", "Open TamioX")?;
    let local = item("terminal", "New Local Terminal")?;
    let hosts = item("host", "Servers")?;
    let settings = item("settings", "Settings")?;
    let quit = item("quit", "Quit TamioX")?;
    let separator = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&open, &local, &hosts, &settings, &separator, &quit])?;
    let mut tray = TrayIconBuilder::new()
        .tooltip("TamioX")
        .menu(&menu)
        .show_menu_on_left_click(true);
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.on_menu_event(|app, event| {
        let action = event.id().as_ref();
        if action == "quit" {
            app.exit(0);
            return;
        }
        if !matches!(action, "open" | "terminal" | "host" | "settings") {
            return;
        }
        if let Some(window) = app.get_webview_window("main") {
            #[cfg(target_os = "macos")]
            let _ = app.set_dock_visibility(true);
            let _ = window.show();
            let _ = window.unminimize();
            let _ = window.set_focus();
            if action != "open" {
                let _ = window.emit("navigation", action);
            }
        }
    })
    .build(app)?;
    #[cfg(target_os = "macos")]
    if let Some(window) = app.get_webview_window("main") {
        let handle = app.handle().clone();
        window.on_window_event(move |e| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = e {
                api.prevent_close();
                if let Some(w) = handle.get_webview_window("main") {
                    let _ = w.hide();
                    let _ = handle.set_dock_visibility(false);
                }
            }
        });
    }
    Ok(())
}
