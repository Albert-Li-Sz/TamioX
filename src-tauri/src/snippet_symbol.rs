//! Snippet visuals use AppKit where available. Commands and server details
//! stay in the webview. A native menu returns only the chosen action index.
use tauri::WebviewWindow;

#[cfg(target_os = "macos")]
extern "C" {
    fn tx_snippet_symbol(name: *const std::ffi::c_char, out: *mut u8, limit: usize) -> usize;
    fn tx_snippet_menu(data: *const u8, size: usize) -> i32;
}

#[cfg(target_os = "macos")]
async fn on_main<T: Send + 'static>(
    window: WebviewWindow,
    render: impl FnOnce() -> Option<T> + Send + 'static,
) -> Option<T> {
    if window.label() != "main" {
        return None;
    }
    let (send, receive) = tokio::sync::oneshot::channel();
    window
        .run_on_main_thread(move || {
            let _ = send.send(render());
        })
        .ok()?;
    receive.await.ok()?
}

fn symbol_name(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

#[tauri::command]
pub async fn snippet_symbol(window: WebviewWindow, name: String) -> Option<String> {
    if !symbol_name(&name) {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let name = std::ffi::CString::new(name).ok()?;
        on_main(window, move || {
            let mut image = [0u8; 16 * 1024];
            // AppKit copies at most the provided capacity and retains neither pointer.
            let size = unsafe { tx_snippet_symbol(name.as_ptr(), image.as_mut_ptr(), image.len()) };
            (size > 0 && size <= image.len()).then(|| STANDARD.encode(&image[..size]))
        })
        .await
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = window;
        None
    }
}

#[tauri::command]
pub async fn snippet_menu(window: WebviewWindow, entries: Vec<(String, bool)>) -> Option<i32> {
    if !(3..=5).contains(&entries.len())
        || entries
            .iter()
            .any(|(s, _)| s.is_empty() || s.len() > 128 || s.chars().any(char::is_control))
    {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        let data = serde_json::to_vec(&entries).ok()?;
        on_main(window, move || {
            // The menu reads the JSON during this synchronous call.
            Some(unsafe { tx_snippet_menu(data.as_ptr(), data.len()) })
        })
        .await
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = window;
        None
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_bounded_system_symbol_names_are_requested() {
        for name in ["terminal", "wrench.and.screwdriver", "person.2.fill"] {
            assert!(super::symbol_name(name));
        }
        for name in ["", "folder/file", "terminal\0", &"x".repeat(129)] {
            assert!(!super::symbol_name(name));
        }
    }
}
