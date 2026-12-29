// Tauri owns the status items, menu events and lifetimes. AppKit supplies the
// attributed two-line title and transient popover that Tauri does not expose.
use super::{activate, frame_interval, Labels, Reading, Server};
use std::{
    cell::OnceCell,
    ffi::{c_char, c_void, CStr},
};
use tauri::{
    tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconEvent},
    AppHandle,
};

extern "C" {
    fn tx_sidebar_update(
        window: *mut c_void,
        label: *const c_char,
        blocked: bool,
        action: extern "C" fn(*const c_char),
    ) -> u8;
    fn tx_tray_main(item: *const c_void);
    fn tx_tray_terminal_icon(data: *mut u8, size: usize) -> bool;
    fn tx_tray_frame(index: usize, data: *const u8, size: usize);
    fn tx_tray_update(
        item: *const c_void,
        data: *const u8,
        size: usize,
        action: extern "C" fn(*const c_char),
    );
    fn tx_tray_popover(item: *const c_void, toggle: bool);
}

pub fn terminal_icon() -> Option<tauri::image::Image<'static>> {
    let mut rgba = vec![0; 32 * 32 * 4];
    // The bridge writes a single template glyph into this bounded RGBA buffer.
    unsafe { tx_tray_terminal_icon(rgba.as_mut_ptr(), rgba.len()) }
        .then(|| tauri::image::Image::new_owned(rgba, 32, 32))
}

// AppKit button actions run on the main thread, where the application is set up.
thread_local! {
    static APPLICATION: OnceCell<AppHandle> = const { OnceCell::new() };
}

pub fn sidebar(window: &tauri::WebviewWindow, label: &str, blocked: bool) -> Result<u8, String> {
    use tauri::Manager;
    let label = std::ffi::CString::new(label).map_err(|e| e.to_string())?;
    let native = window.ns_window().map_err(|e| e.to_string())?;
    // This control must also work on a Mac without a status item.
    APPLICATION.with(|slot| {
        slot.get_or_init(|| window.app_handle().clone());
    });
    Ok(unsafe { tx_sidebar_update(native, label.as_ptr(), blocked, navigate) })
}

extern "C" fn navigate(action: *const c_char) {
    if action.is_null() {
        return;
    }
    // The bridge borrows NSString.UTF8String only for this synchronous call.
    let Ok(action) = unsafe { CStr::from_ptr(action) }.to_str() else {
        return;
    };
    APPLICATION.with(|app| {
        if let Some(app) = app.get() {
            activate(app, action);
        }
    });
}

fn with_item(tray: &TrayIcon, f: impl FnOnce(*const c_void) + Send + 'static) -> tauri::Result<()> {
    tray.with_inner_tray_icon(move |inner| {
        if let Some(item) = inner.ns_status_item() {
            let pointer: *const _ = &*item;
            f(pointer.cast());
        }
    })
}

pub fn setup(tray: &TrayIcon) -> tauri::Result<()> {
    let app = tray.app_handle().clone();
    with_item(tray, move |item| {
        APPLICATION.with(|slot| {
            let _ = slot.set(app);
        });
        let frames: [&[u8]; 6] = [
            include_bytes!("../../icons/tray/cat0.png"),
            include_bytes!("../../icons/tray/cat1.png"),
            include_bytes!("../../icons/tray/cat2.png"),
            include_bytes!("../../icons/tray/cat3.png"),
            include_bytes!("../../icons/tray/cat4.png"),
            include_bytes!("../../icons/tray/offline.png"),
        ];
        // with_item keeps NSStatusItem retained for the call. AppKit copies
        // the image data on the main thread and caches each frame once.
        unsafe {
            tx_tray_main(item);
            for (index, frame) in frames.iter().enumerate() {
                tx_tray_frame(index, frame.as_ptr(), frame.len());
            }
        }
    })
}

pub struct Presentation {
    history: super::TrafficHistory,
}
impl Presentation {
    pub fn new(tray: &TrayIcon) -> tauri::Result<Self> {
        tray.on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button,
                button_state,
                ..
            } = event
            {
                let toggle = button == MouseButton::Left && button_state == MouseButtonState::Up;
                if toggle || button == MouseButton::Right {
                    // The event only borrows the status item for this call.
                    let _ = with_item(tray, move |item| unsafe { tx_tray_popover(item, toggle) });
                }
            }
        });
        Ok(Self {
            history: super::TrafficHistory::default(),
        })
    }

    pub fn refresh(
        &mut self,
        tray: &TrayIcon,
        server: &Server,
        labels: &Labels,
        theme: &str,
        reading: &Reading,
    ) -> tauri::Result<()> {
        self.history
            .update(reading.retain_history, reading.time, reading.traffic);
        let state = serde_json::to_vec(&serde_json::json!({
            "server": server,
            "labels": labels,
            "reading": reading,
            "curves": self.history.curves(),
            "theme": theme,
            "interval": frame_interval(reading.gauges[0]),
        }))?;
        with_item(tray, move |item| {
            // The JSON buffer outlives the synchronous decode inside AppKit.
            unsafe { tx_tray_update(item, state.as_ptr(), state.len(), navigate) }
        })?;
        // This also resizes the tray's mouse tracking rect after the title changes.
        tray.set_tooltip(Some(&server.name))
    }
}
