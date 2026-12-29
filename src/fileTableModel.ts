import type { FileEntry, FileLocation } from "./fileOperations"

export const fileRowHeight = 38
const units = ["B", "KB", "MB", "GB", "TB", "PB"]

export function fileSize(bytes: number) {
  let value = Number.isFinite(bytes) ? Math.max(0, bytes) : 0
  let unit = 0
  while (value >= 1000 && unit < units.length - 1) {
    value /= 1000
    ++unit
  }
  return value.toFixed(!unit || value >= 100 ? 0 : 1) + " " + units[unit]
}

export function fileTimestamp(seconds: number | null) {
  if (seconds == null || !Number.isFinite(seconds)) return undefined
  const date = new Date(seconds * 1000)
  return Number.isFinite(date.valueOf()) ? date : undefined
}

export function validItemName(name: string, local: boolean, windows: boolean) {
  if (!name.trim() || name === "." || name === ".." || /[\/\0]/.test(name)) return false
  if (!windows) return true
  // ssh2 on Windows interprets backslashes as path separators even on SFTP.
  if (/\\|^[a-z]:/i.test(name)) return false
  if (!local) return true
  const stem = name.split(".")[0].trimEnd()
  return (
    !/[<>:"|?*]|\p{Cc}|[ .]$/u.test(name) &&
    !/^(?:con|prn|aux|nul|conin\$|conout\$|(?:com|lpt)[0-9¹²³])$/i.test(stem)
  )
}

export function dropFolder(target: Element, current: FileLocation): FileLocation | undefined {
  // A plain file row is not a drop zone, even when nested inside a scroll view.
  const zone = target.closest<HTMLElement>("[data-fb-folder], .fb-row, .fb-columns, .fb-scroll")
  if (!zone) return
  const path = zone.dataset.fbFolder
  if (path) return { ...current, path }
  if (zone.classList.contains("fb-scroll")) return current
}

export function nextSelectable(entries: FileEntry[], parent: boolean, index: number, step: 1 | -1) {
  const offset = Number(parent)
  for (let i = index; i >= 0 && i < entries.length + offset; i += step) {
    if (!entries[i - offset]?.unavailable) return i
  }
  return -1
}
