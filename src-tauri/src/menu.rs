// AppKit handles the Edit menu through the responder chain so text fields,
// terminal paste protections and standard window controls keep working.
use std::{
    collections::HashMap,
    sync::atomic::{AtomicU8, Ordering},
};
use tauri::{
    menu::{
        AboutMetadata, Menu, MenuItem, PredefinedMenuItem as Native, Submenu, WINDOW_SUBMENU_ID,
    },
    App, AppHandle, Manager,
};

struct MenuState(AtomicU8);

#[derive(Clone, Copy, Default, serde::Deserialize)]
pub(crate) struct Shortcuts {
    find: bool,
    zoom: bool,
}
impl Shortcuts {
    fn key(self, chinese: bool) -> u8 {
        u8::from(chinese) | (u8::from(self.find) << 1) | (u8::from(self.zoom) << 2)
    }
}

extern "C" {
    fn tx_tray_prefers_chinese() -> bool;
    fn tx_close_auxiliary_window() -> bool;
}

pub fn setup(app: &App) -> tauri::Result<()> {
    // Match the system during launch, before the webview reads the user's
    // override. The bridge only reads NSLocale.preferredLanguages.
    let chinese = unsafe { tx_tray_prefers_chinese() };
    install(app.handle(), chinese, Shortcuts::default())?;
    app.manage(MenuState(AtomicU8::new(u8::from(chinese))));
    app.on_menu_event(|app, event| {
        if let Some(action) = event.id().as_ref().strip_prefix("application:") {
            if action == "close-window" && unsafe { tx_close_auxiliary_window() } {
                return;
            }
            crate::tray::activate(app, action);
        }
    });
    Ok(())
}

pub fn refresh(app: &AppHandle, language: &str, shortcuts: Shortcuts) -> tauri::Result<()> {
    let current = app.state::<MenuState>();
    let chinese = language == "zh";
    let key = shortcuts.key(chinese);
    if current.0.load(Ordering::Relaxed) != key {
        install(app, chinese, shortcuts)?;
        current.0.store(key, Ordering::Relaxed);
    }
    Ok(())
}

fn install(app: &AppHandle, chinese: bool, shortcuts: Shortcuts) -> tauri::Result<()> {
    let translations: HashMap<&str, &str> =
        serde_json::from_str(include_str!("../../src/i18n/tray.json"))?;
    let t = |label: &'static str| {
        if chinese {
            translations.get(label).copied().unwrap_or(label)
        } else {
            label
        }
    };
    let command = |id: &str, title: &'static str, shortcut: Option<&str>| {
        MenuItem::with_id(app, format!("application:{id}"), t(title), true, shortcut)
    };
    let separator = || Native::separator(app);
    let application = Submenu::with_items(
        app,
        "TamioX",
        true,
        &[
            &Native::about(
                app,
                Some(t("About TamioX")),
                Some(AboutMetadata {
                    name: Some("TamioX".into()),
                    copyright: Some(
                        "© 2026 Albert_Li\n\nTamio / Rayon\n© 2022 Lakr Aream\n© 2026 mizorewww and catussh contributors"
                            .into(),
                    ),
                    ..Default::default()
                }),
            )?,
            &command("updates", "Check for Updates…", None)?,
            &separator()?,
            &command("settings", "Settings…", Some("Cmd+Comma"))?,
            &separator()?,
            &Native::services(app, Some(t("Services")))?,
            &separator()?,
            &Native::hide(app, Some(t("Hide TamioX")))?,
            &Native::hide_others(app, Some(t("Hide Others")))?,
            &Native::show_all(app, Some(t("Show All")))?,
            &separator()?,
            // Keep Cmd+Q and tray Quit on the same confirmation path.
            &command("quit", "Quit TamioX", Some("Cmd+Q"))?,
        ],
    )?;
    let file = Submenu::with_items(
        app,
        t("File"),
        true,
        &[
            &command("new-server", "New Server…", Some("Cmd+Shift+N"))?,
            &command("open-terminals", "Open Terminals…", Some("Cmd+Shift+T"))?,
            &command("terminal", "New Local Terminal", Some("Cmd+T"))?,
            &separator()?,
            &command("close-window", "Close Window", Some("Cmd+W"))?,
        ],
    )?;
    let edit = Submenu::with_items(
        app,
        t("Edit"),
        true,
        &[
            &Native::undo(app, Some(t("Undo")))?,
            &Native::redo(app, Some(t("Redo")))?,
            &separator()?,
            &Native::cut(app, Some(t("Cut")))?,
            &Native::copy(app, Some(t("Copy")))?,
            &Native::paste(app, Some(t("Paste")))?,
            &Native::select_all(app, Some(t("Select All")))?,
            &separator()?,
            &command("find", "Find…", (!shortcuts.find).then_some("Cmd+F"))?,
        ],
    )?;
    let view = Submenu::with_items(
        app,
        t("View"),
        true,
        &[
            &command("toggle-sidebar", "Toggle Sidebar", Some("Ctrl+Cmd+S"))?,
            &separator()?,
            &command("home", "Home", Some("Cmd+1"))?,
            &command("host", "Servers", Some("Cmd+2"))?,
            &command("identity", "Identities", Some("Cmd+3"))?,
            &command("snippet", "Snippets", Some("Cmd+4"))?,
            &command("forward", "Port Forward", Some("Cmd+5"))?,
            &separator()?,
            &Native::fullscreen(app, Some(t("Toggle Full Screen")))?,
        ],
    )?;
    let window = Submenu::with_id_and_items(
        app,
        WINDOW_SUBMENU_ID,
        t("Window"),
        true,
        &[
            &Native::minimize(app, Some(t("Minimize")))?,
            &Native::zoom(app, Some(t("Zoom")))?,
            &separator()?,
            &command(
                "main-window",
                "Main Window",
                (!shortcuts.zoom).then_some("Cmd+0"),
            )?,
            &separator()?,
            &Native::bring_all_to_front(app, Some(t("Bring All to Front")))?,
        ],
    )?;
    app.set_menu(Menu::with_items(
        app,
        &[&application, &file, &edit, &view, &window],
    )?)?;
    Ok(())
}
