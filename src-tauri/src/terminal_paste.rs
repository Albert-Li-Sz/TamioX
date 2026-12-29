use crate::Reply;
use tauri::WebviewWindow;

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn tx_cancel_terminal_paste(window: *mut std::ffi::c_void, id: *const std::ffi::c_char);
}

// Closing or switching the terminal invalidates the in-memory paste immediately.
// Only the matching sheet may be dismissed, even if another alert has opened.
#[tauri::command]
pub fn cancel_terminal_paste(window: WebviewWindow, id: String) -> Reply<()> {
    if window.label() != "main" || id.len() != 36 || uuid::Uuid::parse_str(&id).is_err() {
        return Err("Invalid paste request".into());
    }
    #[cfg(target_os = "macos")]
    {
        let id = std::ffi::CString::new(id).map_err(|e| e.to_string())?;
        let main = window.clone();
        window
            .run_on_main_thread(move || {
                if let Ok(native) = main.ns_window() {
                    // AppKit borrows the window and copies the ID during this call.
                    unsafe { tx_cancel_terminal_paste(native, id.as_ptr()) }
                }
            })
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}
