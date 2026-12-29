// Only the main webview supplies display data. Opening a terminal or changing
// a pin goes back through the same navigation and trust checks as the sidebar.
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, sync::Mutex};
use tauri::{
    menu::{CheckMenuItem, PredefinedMenuItem, Submenu},
    tray::{TrayIcon, TrayIconBuilder},
    App, AppHandle, Emitter, Manager, WebviewWindow,
};

type Menu = tauri::menu::Menu<tauri::Wry>;
type MenuItem = tauri::menu::MenuItem<tauri::Wry>;

#[cfg(not(target_os = "macos"))]
mod desktop;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(not(target_os = "macos"))]
use desktop as platform;
#[cfg(target_os = "macos")]
use macos as platform;

#[derive(Deserialize, Serialize)]
struct Labels {
    open: String,
    local: String,
    sessions: String,
    servers: String,
    manage: String,
    settings: String,
    quit: String,
    pin: String,
    unpin: String,
    terminal: String,
    monitor: String,
    gauges: [String; 3],
}

#[derive(Deserialize, Serialize)]
struct Server {
    id: String,
    name: String,
    address: String,
    pinned: bool,
    eligible: bool,
}

#[derive(Deserialize)]
struct Shell {
    id: String,
    name: String,
}

#[derive(Deserialize, Serialize)]
pub struct Reading {
    id: String,
    status: String,
    detail: String,
    #[serde(default, rename = "loadSummary")]
    load_summary: String,
    uptime: Option<f64>,
    #[serde(default, rename = "retainHistory")]
    retain_history: bool,
    time: Option<f64>,
    gauges: [Option<f64>; 3],
    cache: Option<f64>,
    traffic: [Option<f64>; 2],
    rates: [String; 2],
}

#[cfg(any(test, target_os = "macos"))]
#[derive(Default)]
struct TrafficHistory {
    last: Option<f64>,
    series: [std::collections::VecDeque<f64>; 2],
}

#[cfg(any(test, target_os = "macos"))]
impl TrafficHistory {
    fn update(&mut self, retain: bool, time: Option<f64>, traffic: [Option<f64>; 2]) {
        if !retain {
            *self = Self::default();
            return;
        }
        if time.is_none() || self.last == time {
            return;
        }
        self.last = time;
        for (series, value) in self.series.iter_mut().zip(traffic) {
            if let Some(value) = value.filter(|v| v.is_finite()) {
                if series.len() >= 60 {
                    series.pop_front();
                }
                series.push_back(value);
            }
        }
    }

    fn curves(&self) -> [Vec<f64>; 2] {
        self.series.each_ref().map(|series| {
            let lo = series.iter().copied().fold(f64::INFINITY, f64::min);
            let hi = series.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let scale = (hi - lo).max(0.0001);
            series.iter().map(|v| (v - lo) / scale).collect()
        })
    }
}

#[derive(Deserialize)]
pub struct Layout {
    labels: Labels,
    servers: Vec<Server>,
    #[serde(default, rename = "pinOrder")]
    pin_order: Vec<String>,
    sessions: Vec<Shell>,
    theme: String,
    #[cfg(target_os = "macos")]
    language: String,
    #[cfg(target_os = "macos")]
    #[serde(default)]
    shortcuts: crate::menu::Shortcuts,
}

// The operating system handles menu mnemonics and keyboard shortcuts.
// A saved name must never introduce either, or an invisible line break.
fn menu_text(value: &str) -> String {
    value
        .replace(
            |c: char| {
                c.is_control()
                    || matches!(
                        c,
                        '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
                    )
            },
            " ",
        )
        .replace('&', "&&")
}

fn frame_interval(cpu: Option<f64>) -> u64 {
    match cpu {
        None => 0,
        Some(n) if n < 5.0 => 1000,
        Some(n) if n < 20.0 => 500,
        Some(n) if n < 50.0 => 250,
        Some(n) if n < 80.0 => 100,
        Some(_) => 50,
    }
}

pub(crate) fn activate(app: &AppHandle, action: &str) {
    if action == "quit" {
        crate::desktop::ask_quit(app);
        return;
    }
    if action != "close-window"
        && action != "close"
        && !action.starts_with("pin:")
        && !action.starts_with("unpin:")
    {
        crate::desktop::show(app);
    }
    if action != "open" {
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.emit("navigation", action);
        }
    }
}

fn item(app: &AppHandle, action: &str, text: &str) -> tauri::Result<MenuItem> {
    let accelerator = match action {
        "settings" if cfg!(target_os = "macos") => Some("Cmd+Comma"),
        "quit" if cfg!(target_os = "macos") => Some("Cmd+Q"),
        _ => None,
    };
    MenuItem::with_id(
        app,
        format!("tray:{action}"),
        menu_text(text),
        true,
        accelerator,
    )
}

// AppIndicator on Linux keeps its first menu, so update that object in place.
fn clear(menu: &Menu) -> tauri::Result<()> {
    for entry in menu.items()?.into_iter().rev() {
        menu.remove(&entry)?;
    }
    Ok(())
}

fn main_menu(app: &AppHandle, menu: &Menu, layout: &Layout) -> tauri::Result<()> {
    let l = &layout.labels;
    clear(menu)?;
    menu.append(&item(app, "open", &l.open)?)?;
    menu.append(&item(app, "terminal", &l.local)?)?;
    if !layout.sessions.is_empty() {
        menu.append(&PredefinedMenuItem::separator(app)?)?;
        menu.append(&MenuItem::new(app, &l.sessions, false, None::<&str>)?)?;
        #[cfg(target_os = "macos")]
        let icon = macos::terminal_icon();
        for shell in &layout.sessions {
            #[cfg(target_os = "macos")]
            {
                let session = tauri::menu::IconMenuItem::with_id(
                    app,
                    format!("tray:session:{}", shell.id),
                    menu_text(&shell.name),
                    true,
                    None,
                    None::<&str>,
                )?;
                session.set_icon_templated(icon.clone())?;
                menu.append(&session)?;
            }
            #[cfg(not(target_os = "macos"))]
            menu.append(&item(app, &format!("session:{}", shell.id), &shell.name)?)?;
        }
    }
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    if layout.servers.is_empty() {
        menu.append(&item(app, "host", &l.servers)?)?;
    } else {
        let hosts = Submenu::new(app, &l.servers, true)?;
        let pins = Submenu::new(app, &l.pin, true)?;
        for server in &layout.servers {
            hosts.append(&item(app, &format!("host:{}", server.id), &server.name)?)?;
            let action = if server.pinned { "unpin" } else { "pin" };
            pins.append(&CheckMenuItem::with_id(
                app,
                format!("tray:{action}:{}", server.id),
                menu_text(&server.name),
                server.pinned || server.eligible,
                server.pinned,
                None::<&str>,
            )?)?;
        }
        hosts.append(&PredefinedMenuItem::separator(app)?)?;
        hosts.append(&item(app, "host", &l.manage)?)?;
        menu.append(&hosts)?;
        menu.append(&pins)?;
    }
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    menu.append(&item(app, "settings", &l.settings)?)?;
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    menu.append(&item(app, "quit", &l.quit)?)
}

struct Pin {
    tray: TrayIcon,
    menu: Menu,
    presentation: platform::Presentation,
}

impl Pin {
    fn new(app: &AppHandle, server: &Server) -> tauri::Result<Self> {
        let menu = Menu::new(app)?;
        let builder = TrayIconBuilder::new()
            .icon_templated(tauri::include_image!("icons/tray/offline.png"))
            .autosave_name(format!("tamiox.pin.{}", server.id))
            .menu(&menu)
            .show_menu_on_left_click(!cfg!(target_os = "macos"));
        let tray = builder.build(app)?;
        let presentation = platform::Presentation::new(&tray).inspect_err(|_| {
            app.remove_tray_by_id(tray.id());
        })?;
        Ok(Self {
            tray,
            menu,
            presentation,
        })
    }

    fn rebuild(&self, server: &Server, labels: &Labels) -> tauri::Result<()> {
        let app = self.tray.app_handle();
        let menu = &self.menu;
        clear(menu)?;
        menu.append(&MenuItem::new(
            app,
            menu_text(&server.name),
            false,
            None::<&str>,
        )?)?;
        #[cfg(not(target_os = "macos"))]
        self.presentation.add_details(menu)?;
        menu.append(&PredefinedMenuItem::separator(app)?)?;
        menu.append(&item(
            app,
            &format!("host:{}", server.id),
            &labels.terminal,
        )?)?;
        menu.append(&item(
            app,
            &format!("monitor:{}", server.id),
            &labels.monitor,
        )?)?;
        menu.append(&item(app, &format!("unpin:{}", server.id), &labels.unpin)?)?;
        menu.append(&PredefinedMenuItem::separator(app)?)?;
        menu.append(&item(app, "open", &labels.open)?)?;
        menu.append(&item(app, "terminal", &labels.local)?)?;
        menu.append(&PredefinedMenuItem::separator(app)?)?;
        menu.append(&item(app, "quit", &labels.quit)?)
    }
}

impl Drop for Pin {
    fn drop(&mut self) {
        self.tray.app_handle().remove_tray_by_id(self.tray.id());
    }
}

struct Trays {
    menu: Menu,
    pins: HashMap<String, Pin>,
    layout: Option<Layout>,
}

fn ordered_pins<'a>(servers: &'a [Server], order: &[String]) -> Vec<&'a Server> {
    let positions: HashMap<_, _> = order.iter().enumerate().map(|(i, id)| (id, i)).collect();
    let mut pins: Vec<_> = servers.iter().filter(|s| s.pinned).collect();
    pins.sort_by_key(|s| positions.get(&s.id).copied().unwrap_or(usize::MAX));
    pins
}

impl Trays {
    fn update(
        &mut self,
        app: &AppHandle,
        layout: Option<Layout>,
        readings: Vec<Reading>,
    ) -> tauri::Result<()> {
        if let Some(layout) = layout {
            main_menu(app, &self.menu, &layout)?;
            self.pins
                .retain(|id, _| layout.servers.iter().any(|s| s.pinned && s.id == *id));
            for server in ordered_pins(&layout.servers, &layout.pin_order) {
                if !self.pins.contains_key(&server.id) {
                    self.pins.insert(server.id.clone(), Pin::new(app, server)?);
                }
                self.pins[&server.id].rebuild(server, &layout.labels)?;
            }
            self.layout = Some(layout);
        }
        let Some(layout) = &self.layout else {
            return Ok(());
        };
        for reading in readings {
            let Some(pin) = self.pins.get_mut(&reading.id) else {
                continue;
            };
            if let Some(server) = layout.servers.iter().find(|s| s.id == reading.id) {
                pin.presentation.refresh(
                    &pin.tray,
                    server,
                    &layout.labels,
                    &layout.theme,
                    &reading,
                )?;
            }
        }
        Ok(())
    }
}

#[tauri::command]
pub fn native_sidebar(window: WebviewWindow, label: String, blocked: bool) -> Result<u8, String> {
    if window.label() != "main" {
        return Err("Only the main window can set up the sidebar".into());
    }
    #[cfg(target_os = "macos")]
    {
        macos::sidebar(&window, &label, blocked)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (label, blocked);
        Ok(0)
    }
}

#[tauri::command]
pub fn update_tray(
    window: WebviewWindow,
    layout: Option<Layout>,
    readings: Vec<Reading>,
) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Only the main window can update tray items".to_string());
    }
    let app = window.app_handle();
    #[cfg(target_os = "macos")]
    if let Some(layout) = &layout {
        crate::menu::refresh(app, &layout.language, layout.shortcuts)
            .map_err(|err| err.to_string())?;
    }
    // Some Linux desktop environments do not provide a system tray.
    let Some(trays) = app.try_state::<Mutex<Trays>>() else {
        return Ok(());
    };
    let mut trays = trays.lock().map_err(|_| "Tray unavailable")?;
    trays
        .update(app, layout, readings)
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub fn hide_main_window(window: WebviewWindow) -> Result<(), String> {
    if !cfg!(target_os = "macos") || window.label() != "main" {
        return Err("Only the macOS main window can be hidden".into());
    }
    window.hide().map_err(|e| e.to_string())?;
    let _ = window.emit("window-background", true);
    #[cfg(target_os = "macos")]
    {
        let app = window.app_handle();
        // Keep the Dock available if there is no tray to reopen the window.
        if app.try_state::<Mutex<Trays>>().is_some()
            && !app
                .webview_windows()
                .values()
                .any(|win| win.label() != "main" && win.is_visible().unwrap_or(false))
        {
            let _ = app.set_dock_visibility(false);
        }
    }
    Ok(())
}

pub fn setup(app: &App) -> tauri::Result<()> {
    let menu = Menu::with_items(
        app,
        &[
            &item(app.handle(), "open", "Open TamioX")?,
            &item(app.handle(), "quit", "Quit TamioX")?,
        ],
    )?;
    let mut builder = TrayIconBuilder::new()
        .tooltip("TamioX")
        .autosave_name("tamiox.main")
        .menu(&menu)
        .show_menu_on_left_click(true);
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    // Tauri forwards all menu events to this handler, including pinned trays.
    let _main = builder
        .on_menu_event(|app, event| {
            if let Some(action) = event.id().as_ref().strip_prefix("tray:") {
                activate(app, action);
            }
        })
        .build(app)?;
    app.manage(Mutex::new(Trays {
        menu,
        pins: HashMap::new(),
        layout: None,
    }));
    #[cfg(target_os = "macos")]
    {
        macos::setup(&_main)?;
        if let Some(window) = app.get_webview_window("main") {
            let handle = app.handle().clone();
            window.on_window_event(move |e| {
                if let tauri::WindowEvent::CloseRequested { api, .. } = e {
                    api.prevent_close();
                    if let Some(w) = handle.get_webview_window("main") {
                        let _ = hide_main_window(w);
                    }
                }
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traffic_curves_keep_independent_ranges_through_gaps_and_clear_on_revocation() {
        let mut data = TrafficHistory::default();
        data.update(true, Some(1.), [Some(1000.), Some(42.)]);
        data.update(true, Some(1.), [Some(1000.), Some(42.)]);
        data.update(true, None, [None, None]);
        data.update(true, Some(2.), [None, None]);
        data.update(true, Some(3.), [Some(1001.), Some(40.)]);
        data.update(true, Some(4.), [Some(1000.5), None]);
        assert_eq!(data.curves(), [vec![0., 1., 0.5], vec![1., 0.]]);
        for time in 5..100 {
            data.update(true, Some(time as f64), [Some(1.), Some(0.)]);
        }
        assert_eq!(data.curves(), [vec![0.; 60], vec![0.; 60]]);
        data.update(false, None, [None, None]);
        assert!(data.curves().iter().all(Vec::is_empty));
    }

    #[test]
    fn running_speed_matches_cpu_boundaries() {
        assert_eq!(frame_interval(None), 0);
        let readings = [0., 4.9, 5., 19.9, 20., 49.9, 50., 79.9, 80., 100.];
        assert_eq!(
            readings.map(|cpu| frame_interval(Some(cpu))),
            [1000, 1000, 500, 500, 250, 250, 100, 100, 50, 50]
        );
    }

    #[test]
    fn labels_cannot_create_shortcuts_or_new_menu_rows() {
        assert_eq!(menu_text("dev & test\t⌘Q\r\n\u{202e}"), "dev && test ⌘Q   ");
    }

    #[test]
    fn pin_order_never_enables_an_unpinned_server_or_sorts_the_menu() {
        let servers = ["A", "B", "C", "D"].map(|id| Server {
            id: id.into(),
            name: id.into(),
            address: String::new(),
            pinned: id != "C",
            eligible: true,
        });
        let order = ["D", "C", "B"].map(String::from);
        let pins = ordered_pins(&servers, &order);
        assert_eq!(
            pins.iter().map(|s| &*s.id).collect::<Vec<_>>(),
            ["D", "B", "A"]
        );
        assert_eq!(servers[0].id, "A");
    }
}
