//! Native file-manager integration. Remote files enter this module only after a
//! normal transfer has finished writing a local copy chosen by the user.

use crate::{blocking, desktop::clipboard, Reply};
use anyhow::{ensure, Result};
use serde::Deserialize;
use std::{
    fs,
    path::{Component, Path, PathBuf},
    sync::Mutex,
};
use tauri::{plugin::TauriPlugin, AppHandle, Manager, RunEvent, WebviewWindow, Wry};
use tauri_plugin_notification::NotificationExt;
use tempfile::TempDir;

const TOO_MANY: &str = "Select up to 1,024 files or folders at a time.";
const INVALID: &str = "Choose local files or folders with absolute paths.";
const MISSING: &str = "The selected file or folder is unavailable.";
const CLIPBOARD: &str = "The system clipboard is unavailable. Use the file picker instead.";
const COPY: &str = "Could not copy the selected paths.";
const DRAG: &str =
    "Could not start dragging. Show the files in the file manager and copy them from there.";
const EXPORT: &str = "Could not prepare temporary storage. Choose a download folder instead.";
const UNSAFE_OPEN: &str = "Only non-executable documents and media can be opened directly. Show this item in the file manager to inspect it.";

#[derive(Default)]
struct Exports(Mutex<Vec<TempDir>>);

pub fn init() -> TauriPlugin<Wry> {
    tauri::plugin::Builder::new("file-native")
        .setup(|app, _| {
            app.manage(Exports::default());
            Ok(())
        })
        .on_event(|app, event| {
            // Tauri's event loop can terminate the process without dropping state.
            // Keep files alive across drag-end: the receiving app may still be copying.
            if matches!(event, RunEvent::Exit) {
                app.state::<Exports>()
                    .0
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clear();
            }
        })
        .build()
}

fn local_path(path: &Path) -> bool {
    if !path.is_absolute()
        || path.components().any(|c| c == Component::ParentDir)
        || !path
            .to_str()
            .is_some_and(|s| !s.chars().any(char::is_control))
    {
        return false;
    }
    #[cfg(windows)]
    if crate::files::validate_drop(path).is_err() {
        return false;
    }
    true
}

fn check_paths(paths: &[PathBuf]) -> Result<()> {
    ensure!(paths.len() <= 1024, TOO_MANY);
    ensure!(paths.iter().all(|path| local_path(path)), INVALID);
    Ok(())
}

fn reveal_metadata(path: &Path) -> Result<fs::Metadata> {
    ensure!(local_path(path), INVALID);
    let meta = fs::symlink_metadata(path).map_err(|_| anyhow::anyhow!(MISSING))?;
    ensure!(
        meta.is_file() || meta.is_dir() || meta.is_symlink(),
        INVALID
    );
    Ok(meta)
}

fn local_metadata(path: &Path) -> Result<fs::Metadata> {
    let meta = reveal_metadata(path)?;
    ensure!(meta.is_file() || meta.is_dir(), INVALID);
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        ensure!(
            meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            INVALID
        );
    }
    Ok(meta)
}

#[tauri::command]
pub async fn clipboard_files(window: WebviewWindow) -> Reply<Vec<PathBuf>> {
    blocking(move || {
        ensure!(window.is_focused().unwrap_or(false), CLIPBOARD);
        // Only the OS file-list format is accepted. Treating text as a path
        // could upload a local file after a terminal or site copied a string.
        let paths = clipboard(&window, |c| match c.get().file_list() {
            Err(arboard::Error::ContentNotAvailable) => Ok(Vec::new()),
            result => result,
        })
        .map_err(|_| anyhow::anyhow!(CLIPBOARD))?;
        check_paths(&paths)?;
        Ok(paths)
    })
    .await
}

fn copyable_paths(text: &str) -> bool {
    // Paths on a remote SSH server use '/' on every client OS.
    text.len() <= 1024 * 1024
        && text.lines().count() <= 1024
        && !text.is_empty()
        && text.split('\n').all(|line| {
            !line.chars().any(char::is_control)
                && (line.starts_with('/') || local_path(Path::new(line)))
        })
}

#[tauri::command]
pub async fn copy_file_paths(window: WebviewWindow, text: String) -> Reply<()> {
    blocking(move || {
        ensure!(
            window.is_focused().unwrap_or(false) && copyable_paths(&text),
            COPY
        );
        clipboard(&window, |c| c.set_text(text)).map_err(|_| anyhow::anyhow!(COPY))
    })
    .await
}

fn export_folder() -> Result<(TempDir, PathBuf)> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("tamiox-export-").rand_bytes(16);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let dir = builder.tempdir()?;
    let path = dir.path().canonicalize()?;
    #[cfg(windows)]
    let path = PathBuf::from(
        path.to_str()
            .and_then(|p| p.strip_prefix(r"\\?\"))
            .ok_or_else(|| anyhow::anyhow!(EXPORT))?,
    );
    ensure!(local_path(&path), EXPORT);
    Ok((dir, path))
}

#[tauri::command]
pub async fn create_export_folder(app: AppHandle) -> Reply<PathBuf> {
    blocking(move || {
        let (dir, path) = export_folder().map_err(|_| anyhow::anyhow!(EXPORT))?;
        app.state::<Exports>()
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!(EXPORT))?
            .push(dir);
        Ok(path)
    })
    .await
}

fn start_drag(window: WebviewWindow, paths: Vec<PathBuf>) -> Reply<()> {
    #[cfg(target_os = "linux")]
    let window = window.gtk_window().map_err(|_| DRAG)?;
    drag::start_drag(
        &window,
        drag::DragItem::Files(paths),
        drag::Image::Raw(include_bytes!("../icons/32x32.png").to_vec()),
        |_, _| {},
        drag::Options {
            mode: drag::DragMode::Copy,
            ..Default::default()
        },
    )
    .map_err(|_| DRAG.to_owned())
}

#[tauri::command]
pub async fn drag_files(window: WebviewWindow, paths: Vec<PathBuf>) -> Reply<()> {
    let paths = blocking(move || {
        check_paths(&paths)?;
        ensure!(!paths.is_empty(), INVALID);
        for path in &paths {
            local_metadata(path)?;
        }
        Ok(paths)
    })
    .await?;
    // GTK, AppKit and OLE all require the UI thread. Do not block a Tauri
    // worker while Windows waits for the user to release the mouse.
    let (send, receive) = tokio::sync::oneshot::channel();
    let app = window.app_handle().clone();
    app.run_on_main_thread(move || {
        let _ = send.send(start_drag(window, paths));
    })
    .map_err(|_| DRAG)?;
    receive.await.map_err(|_| DRAG)?
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LocalAction {
    Open,
    Reveal,
}

fn nonexecutable(meta: &fs::Metadata) -> bool {
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 != 0 {
            return false;
        }
    }
    true
}

fn document(path: &Path, meta: &fs::Metadata) -> bool {
    if !nonexecutable(meta) {
        return false;
    }
    // A shell's default verb may run a script, an installer or a shortcut.
    // Keep unrecognized types available via Reveal, never dispatch them here.
    let extension = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    const DOCUMENTS: &[&str] = &[
        "txt", "md", "log", "json", "toml", "ini", "conf", "yaml", "yml", "csv", "tsv", "rtf",
        "pdf", "docx", "xlsx", "pptx", "odt", "ods", "odp", "jpg", "jpeg", "png", "gif", "webp",
        "bmp", "heic", "tif", "tiff", "wav", "mp3", "m4a", "flac", "mp4", "m4v", "mov", "mkv",
        "webm",
    ];
    DOCUMENTS.contains(&extension.as_str())
}

fn source_document(path: &Path, meta: &fs::Metadata) -> bool {
    use std::io::Read;
    if !nonexecutable(meta) || meta.len() > 16 * 1024 * 1024 {
        return false;
    }
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !matches!(
        extension.as_str(),
        "" | "xml"
            | "ts"
            | "tsx"
            | "jsx"
            | "js"
            | "css"
            | "cpp"
            | "c"
            | "h"
            | "go"
            | "rs"
            | "swift"
            | "py"
            | "java"
            | "sql"
            | "env"
            | "properties"
    ) {
        return false;
    }
    let mut bytes = Vec::new();
    let Ok(file) = crate::files::read_local_document(path) else {
        return false;
    };
    file.take(8192).read_to_end(&mut bytes).is_ok()
        && !bytes.contains(&0)
        && !std::str::from_utf8(&bytes).is_err_and(|error| error.error_len().is_some())
}

fn open_source(path: &Path) -> Result<()> {
    // Never hand source code or extensionless files to the shell's default
    // action. Use a text editor selected by the OS or a fixed executable.
    #[cfg(target_os = "macos")]
    let opened = std::process::Command::new("/usr/bin/open")
        .args(["-a", "/System/Applications/TextEdit.app"])
        .arg(path)
        .status()
        .is_ok_and(|status| status.success());
    #[cfg(target_os = "linux")]
    let opened = [
        "/usr/bin/gnome-text-editor",
        "/usr/bin/gedit",
        "/usr/bin/kate",
        "/usr/bin/mousepad",
    ]
    .iter()
    .any(|editor| {
        Path::new(editor).is_file() && tauri_plugin_opener::open_path(path, Some(editor)).is_ok()
    });
    #[cfg(windows)]
    let opened = std::env::var_os("SystemRoot").is_some_and(|root| {
        let editor = PathBuf::from(root).join("System32").join("notepad.exe");
        editor.is_absolute()
            && editor.is_file()
            && tauri_plugin_opener::open_path(path, Some(editor.to_string_lossy())).is_ok()
    });
    ensure!(opened, "Could not open this file in a text editor.");
    Ok(())
}

fn reveal(path: &Path) -> Result<()> {
    let meta = reveal_metadata(path)?;
    const ERROR: &str = "Could not show this item in the file manager.";
    // The opener plugin canonicalizes Unix paths and would select the link's
    // target. Pass the original path to the file manager, even for broken links.
    #[cfg(target_os = "macos")]
    if meta.is_symlink() {
        ensure!(
            std::process::Command::new("/usr/bin/open")
                .arg("-R")
                .arg(path)
                .status()
                .is_ok_and(|status| status.success()),
            ERROR
        );
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    if meta.is_symlink() {
        let url = tauri::Url::from_file_path(path).map_err(|_| anyhow::anyhow!(INVALID))?;
        let shown = std::process::Command::new("/usr/bin/dbus-send")
            .args([
                "--session",
                "--print-reply",
                "--dest=org.freedesktop.FileManager1",
                "/org/freedesktop/FileManager1",
                "org.freedesktop.FileManager1.ShowItems",
            ])
            .arg(format!("array:string:{}", url.as_str().replace(',', "%2C")))
            .arg("string:")
            .output()
            .is_ok_and(|output| output.status.success());
        if shown {
            return Ok(());
        }
        let parent = path.parent().ok_or_else(|| anyhow::anyhow!(INVALID))?;
        return tauri_plugin_opener::open_path(parent, None::<&str>)
            .map_err(|_| anyhow::anyhow!(ERROR));
    }
    #[cfg(windows)]
    let _ = meta;
    tauri_plugin_opener::reveal_item_in_dir(path).map_err(|_| anyhow::anyhow!(ERROR))
}

#[tauri::command]
pub async fn local_file_action(path: PathBuf, action: LocalAction) -> Reply<()> {
    blocking(move || match action {
        LocalAction::Open => {
            let meta = local_metadata(&path)?;
            if source_document(&path, &meta) {
                return open_source(&path);
            }
            ensure!(document(&path, &meta), UNSAFE_OPEN);
            tauri_plugin_opener::open_path(path, None::<&str>).map_err(|_| {
                anyhow::anyhow!("Could not open this file with its default application.")
            })
        }
        LocalAction::Reveal => reveal(&path),
    })
    .await
}

// Accept an outcome instead of arbitrary notification text. Even on the lock
// screen, nothing identifies the host, file or underlying error.
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TransferNotice {
    Upload,
    Download,
    Transfer,
    Failed,
    Warning,
}

impl TransferNotice {
    fn message(self, chinese: bool) -> &'static str {
        let (en, zh) = match self {
            Self::Upload => ("Upload complete", "上传完成"),
            Self::Download => ("Download complete", "下载完成"),
            Self::Transfer => ("File transfer complete", "文件传输完成"),
            Self::Failed => ("File transfer failed", "文件传输失败"),
            Self::Warning => ("Check file transfer warnings", "请查看文件传输警告"),
        };
        if chinese {
            zh
        } else {
            en
        }
    }
}

#[tauri::command]
pub fn notify_transfer(window: WebviewWindow, status: TransferNotice, chinese: bool) {
    if window.is_focused().unwrap_or(true) {
        return;
    }
    if window
        .notification()
        .builder()
        .body(status.message(chinese))
        .show()
        .is_err()
    {
        let _ = window.request_user_attention(Some(tauri::UserAttentionType::Informational));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notifications_accept_only_fixed_outcomes_in_both_languages() {
        let labels: serde_json::Value =
            serde_json::from_str(include_str!("../../src/i18n/file_native.json")).unwrap();
        for code in ["upload", "download", "transfer", "failed", "warning"] {
            let status: TransferNotice = serde_json::from_value(serde_json::json!(code)).unwrap();
            assert_eq!(labels[status.message(false)], status.message(true));
        }
        assert!(serde_json::from_value::<TransferNotice>(serde_json::json!(
            "/private/example.txt"
        ))
        .is_err());
    }

    #[test]
    fn exports_are_private_isolated_and_cleaned_up() {
        let (first, first_path) = export_folder().unwrap();
        let (_other, other_path) = export_folder().unwrap();
        assert_ne!(first_path, other_path);
        assert!(first_path.is_absolute());
        assert!(first_path.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&first_path).unwrap().permissions().mode() & 0o077,
                0
            );
        }
        fs::create_dir(first_path.join("folder")).unwrap();
        fs::write(first_path.join("folder/example.txt"), b"example").unwrap();
        drop(first);
        assert!(!first_path.exists());
        assert!(other_path.is_dir());
    }

    #[test]
    fn file_lists_accept_unicode_but_not_urls_or_relative_paths() {
        let (_dir, root) = export_folder().unwrap();
        let file = root.join("测试 文件 #1 & 2.txt");
        assert!(check_paths(&[root.clone(), file.clone()]).is_ok());
        assert!(check_paths(&[root.join("../outside")]).is_err());
        assert!(check_paths(&[root.join("name\nnext")]).is_err());
        assert!(check_paths(&[PathBuf::from("file:///example.txt")]).is_err());
        assert!(check_paths(&[PathBuf::from("relative.txt")]).is_err());
        assert!(check_paths(&vec![file; 1025]).is_err());
    }

    #[test]
    fn path_copy_is_limited_to_paths() {
        assert!(copyable_paths("/var/log/example.log\n/测试 文件.txt"));
        for text in [
            "",
            "text",
            "/tmp/f\n",
            "/tmp/f\ntext",
            "/file\0x",
            "/tmp/a\r\nb",
        ] {
            assert!(!copyable_paths(text));
        }
    }

    #[test]
    fn ordinary_source_documents_can_only_use_a_text_editor() {
        let (_dir, root) = export_folder().unwrap();
        for name in ["notes.ts", "chart.XML", "LICENSE", ".env"] {
            let file = root.join(name);
            fs::write(&file, b"example").unwrap();
            let meta = local_metadata(&file).unwrap();
            assert!(source_document(&file, &meta));
            assert!(!document(&file, &meta));
            fs::write(&file, b"a\0b").unwrap();
            assert!(!source_document(&file, &meta));
        }
    }

    #[test]
    fn only_regular_documents_can_be_opened() {
        let (_dir, root) = export_folder().unwrap();
        assert!(!document(
            &root.join("folder.txt"),
            &local_metadata(&root).unwrap()
        ));
        let file = root.join("example.TXT");
        fs::write(&file, b"example").unwrap();
        let meta = local_metadata(&file).unwrap();
        assert!(document(&file, &meta));
        for name in [
            "installer.pkg",
            "run.command",
            "app.exe",
            "filename.pdf.lnk",
            "site.url",
            "demo.desktop",
            "setup.bat",
            "task.ps1",
            "example.scpt",
            "script.sh",
            "unknown",
        ] {
            assert!(!document(&root.join(name), &meta));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::{symlink, PermissionsExt};
            let link = root.join("link.txt");
            symlink(&file, &link).unwrap();
            assert!(local_metadata(&link).is_err());
            assert!(reveal_metadata(&link).unwrap().is_symlink());
            fs::set_permissions(&file, fs::Permissions::from_mode(0o700)).unwrap();
            assert!(!document(&file, &local_metadata(&file).unwrap()));
            assert!(!source_document(&file, &local_metadata(&file).unwrap()));
            fs::remove_file(file).unwrap();
            assert!(reveal_metadata(&link).unwrap().is_symlink());
        }
    }

    #[cfg(windows)]
    #[test]
    fn only_local_drives_are_valid_windows_sources() {
        assert!(local_path(Path::new(r"C:\Users\Example\report.txt")));
        for path in [
            r"\\server\share\item",
            r"\\?\C:\Users\Example",
            r"\\.\pipe\item",
            r"C:\Users\Example\report.txt:extra",
            r"C:\Users\folder:extra\file.txt",
            r"C:\Users\NUL.txt",
            r"C:\Users\COM1\example.txt",
        ] {
            assert!(!local_path(Path::new(path)));
        }
    }
}
