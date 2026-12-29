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
    fn tx_tray_main(item: *const c_void);
    fn tx_tray_frame(index: usize, data: *const u8, size: usize);
    fn tx_tray_update(
        item: *const c_void,
        data: *const u8,
        size: usize,
        action: extern "C" fn(*const c_char),
    );
    fn tx_tray_popover(item: *const c_void, toggle: bool);
}

// AppKit button actions run on the main thread, where the application is set up.
thread_local! {
    static APPLICATION: OnceCell<AppHandle> = const { OnceCell::new() };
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

pub struct Presentation;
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
        Ok(Self)
    }

    pub fn refresh(
        &mut self,
        tray: &TrayIcon,
        server: &Server,
        labels: &Labels,
        theme: &str,
        reading: &Reading,
    ) -> tauri::Result<()> {
        let state = serde_json::to_vec(&serde_json::json!({
            "server": server,
            "labels": labels,
            "reading": reading,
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
