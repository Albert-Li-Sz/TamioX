import type { FileEntry } from "./fileOperations.ts"

export function decoded(text: string) {
  const bom = text.startsWith("\uFEFF") ? "\uFEFF" : ""
  const line = text.includes("\r\n") ? "\r\n" : "\n"
  return { bom, line, value: text.slice(bom.length).replaceAll("\r\n", "\n") }
}

export function changes(before: string, after: string) {
  const a = before.split("\n"), b = after.split("\n")
  let start = 0, end = 0
  while (start < a.length && a[start] === b[start]) start++
  while (end < Math.min(a.length, b.length) - start && a[a.length - 1 - end] === b[b.length - 1 - end]) end++
  return { line: start + 1, removed: a.slice(start, a.length - end), added: b.slice(start, b.length - end) }
}

function unsafe(entry: FileEntry, windows: boolean) {
  return entry.link || !!entry.unavailable || (windows && (
    /[<>:"/\\|?*\x00-\x1f]|[ .]$/.test(entry.name) || /^(con|prn|aux|nul|com[0-9]|lpt[0-9])(?:\.|$)/i.test(entry.name)
  ))
}

export function compareEntries(from: FileEntry[], to: FileEntry[], sensitive: boolean, windows: boolean) {
  const key = (name: string) => sensitive ? name : name.normalize("NFC").toLowerCase()
  const targets = new Map(to.map(e => [key(e.name), e]))
  const counts = new Map<string, number>()
  for (const entry of from) counts.set(key(entry.name), 1 + (counts.get(key(entry.name)) ?? 0))
  return from.map(entry => {
    const k = key(entry.name), target = targets.get(k)
    const blocked = unsafe(entry, windows) || counts.get(k)! > 1 ||
      !!target && (target.name !== entry.name || target.dir !== entry.dir || unsafe(target, windows) || entry.dir)
    const reason = blocked ? "Review separately" : !target ? "New" :
      target.size !== entry.size || target.modified !== entry.modified ? "Changed" : "Same size and time"
    return { entry, target, blocked, reason }
  })
}
