import { getCurrentWindow } from "@tauri-apps/api/window"
import { call, desktop, language, t } from "./api"

// Native events are scoped to the window, including all mounted but hidden tabs.
// Hit-test the visible view for every drop, even if the preceding hover was elsewhere.
export function listenFileDrop(
  onDrop: (paths: string[], target: Element) => void,
  onHover?: (target: Element | null) => void,
): () => void {
  if (!desktop) return () => {}
  let active = true
  const listener = getCurrentWindow().onDragDropEvent(({ payload }) => {
    if (!active) return
    if (payload.type === "leave") {
      onHover?.(null)
      return
    }
    // Wry 0.58 forwards AppKit points and GTK widget coordinates unchanged.
    // WebView2 reports physical client pixels, including Windows display scaling.
    const scale = navigator.userAgent.includes("Windows") ? window.devicePixelRatio || 1 : 1
    const { x, y } = payload.position
    const target = document.elementFromPoint(x / scale, y / scale)
    if (payload.type === "drop") {
      onHover?.(null)
      if (target && payload.paths.length) onDrop(payload.paths, target)
    } else {
      onHover?.(target)
    }
  })
  void listener.catch(() => {
    if (active) onHover?.(null)
  })
  return () => {
    active = false
    void listener.then((unlisten) => unlisten()).catch(() => {})
  }
}

async function native<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await call<T>(command, args)
  } catch (error) {
    throw t(String(error))
  }
}

// Reading file references is deliberately separate from enqueueing transfers.
// The files view reviews sources and the current destination with the user.
export const clipboardFiles = () => native<string[]>("clipboard_files")
export const copyFilePaths = (text: string) => native<void>("copy_file_paths", { text })
export const dragFiles = (paths: string[]) => native<void>("drag_files", { paths })
export const openLocal = (path: string) => native<void>("local_file_action", { path, action: "open" })
export const revealLocal = (path: string) => native<void>("local_file_action", { path, action: "reveal" })
export const createExportFolder = () => native<string>("create_export_folder")
export const notifyTransfer = (
  outcome: boolean | "warning",
  direction: "upload" | "download" | "transfer" = "transfer",
) => {
  const status = outcome === "warning" ? "warning" : outcome ? direction : "failed"
  return native<void>("notify_transfer", { status, chinese: language === "zh" })
}
