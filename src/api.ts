import { Channel, invoke, isTauri } from "@tauri-apps/api/core"
import { open, save } from "@tauri-apps/plugin-dialog"
import { openUrl as launch } from "@tauri-apps/plugin-opener"
import { empty, type Catalog } from "./model"
import { translateSshDiagnostic } from "./sshDiagnostics"
import { measurePerformance } from "./performance"
export const desktop = isTauri()
let translations: Record<string, string> = Object.create(null)
let chinese: Promise<typeof import("./translations")> | undefined
let languageVersion = 0
export let language: "zh" | "en" = "en"

// The language changes once its dictionaries are ready, so the interface never
// shows untranslated keys. Callers repaint when the returned promise resolves.
export async function applyLanguage(pref: string | null) {
  const next = pref === "en" || pref === "zh" ? pref : navigator.language.startsWith("zh") ? "zh" : "en"
  const version = ++languageVersion
  if (next === "zh") {
    chinese ??= import("./translations").catch((error) => {
      chinese = undefined
      throw error
    })
    translations = (await chinese).default
  }
  // A newer choice may have arrived while the dictionaries were loading.
  if (version !== languageVersion) return
  language = next
  document.documentElement.lang = next === "zh" ? "zh-CN" : "en"
}
export const t = (s: string) =>
  language === "zh" ? (translations[s] ?? translateSshDiagnostic(s, translations)) : s
export interface TerminalTransfer {
  token: string
  phase: "choose" | "progress" | "done" | "error" | "cancelled"
  upload: boolean
  name: string
  bytes: number
  total: number | null
  error: string
}
export type JobEvent =
  | { type: "transfer"; value: TerminalTransfer }
  | { type: "data" | "banner" | "account" | "status" | "end"; value: string }
  | { type: "authentication"; value: { username: string; identity: string | null } }
  | { type: "ready" }
  | { type: "progress"; value: number }
export function call<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
  if (!desktop) return Promise.reject(t("Open the desktop app to use this feature."))
  return invoke<T>(cmd, args)
}
export function stream(
  cmd: string,
  id: string,
  args: Record<string, unknown>,
  on: (event: JobEvent) => void,
) {
  if (!desktop) {
    let live = true
    queueMicrotask(() => {
      if (live) on({ type: "end", value: t("Open the desktop app to use this feature.") })
    })
    return () => {
      live = false
    }
  }
  const events = new Channel<JobEvent>(on)
  const started = call<void>(cmd, { id, events, ...args })
  started.catch((e) => on({ type: "end", value: String(e) }))
  return () => {
    void started.then(() =>
      cmd === "desktop_start" ? call("desktop_input", { id, input: { kind: "stop" } }) : call("input", { id }),
    ).catch(() => {})
  }
}
export const load = () =>
  measurePerformance("catalog-load", () => (desktop ? call<Catalog>("catalog") : Promise.resolve(empty)))
export const edit = (
  kind: string,
  data: unknown,
  secret?: { value: string; passphrase: string },
  trustProxy = false,
  credentialProtocol?: import("./model").Protocol,
) => call<Catalog>("edit", { edit: { kind, data }, secret, trustProxy, credentialProtocol })
export const stop = (id: string) => call("input", { id }).catch(() => {})

type PickerOptions = { title?: string; defaultPath?: string }
export async function choosePath(kind: "file" | "folder" | "save", options: PickerOptions = {}) {
  if (!desktop) return null
  if (kind === "save") return save(options)
  return open({ ...options, directory: kind === "folder", multiple: false })
}
export async function choosePaths(kind: "file" | "folder", options: PickerOptions = {}): Promise<string[]> {
  if (!desktop) return []
  return (await open({ ...options, directory: kind === "folder", multiple: true })) ?? []
}
export async function openUrl(url: string) {
  const dest = new URL(url)
  if (!["https:", "http:"].includes(dest.protocol) || dest.username || dest.password)
    throw new Error(t("Only HTTP and HTTPS links are supported."))
  if (desktop) return launch(dest.href)
  window.open(dest.href, "_blank", "noopener,noreferrer")
}
export function writeClipboard(text: string, html?: string): Promise<void> {
  if (desktop) return call("clipboard_write", { text, html })
  if (!html) return navigator.clipboard.writeText(text)
  const content: Record<string, Blob> = { "text/html": new Blob([html], { type: "text/html" }) }
  if (text) content["text/plain"] = new Blob([text], { type: "text/plain" })
  return navigator.clipboard.write([new ClipboardItem(content)])
}
export function readClipboard(): Promise<string> {
  return desktop ? call("clipboard_read") : navigator.clipboard.readText()
}
