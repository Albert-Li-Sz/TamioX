import { Channel, invoke, isTauri } from "@tauri-apps/api/core"
import { empty, type Catalog } from "./model"
import zh from "./zh.json"
export const desktop = isTauri()
export const language =
  localStorage.getItem("language") ?? (navigator.language.startsWith("zh") ? "zh" : "en")
export const t = (s: string) => (language === "zh" ? ((zh as Record<string, string>)[s] ?? s) : s)
export type JobEvent =
  { type: "data" | "status" | "end"; value: string } | { type: "ready" } | { type: "progress"; value: number }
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
  const events = new Channel<JobEvent>(on)
  const started = call<void>(cmd, { id, events, ...args })
  started.catch((e) => on({ type: "end", value: String(e) }))
  return () => {
    void started.then(() => call("input", { id })).catch(() => {})
  }
}
export const load = () => (desktop ? call<Catalog>("catalog") : Promise.resolve(empty))
export const edit = (kind: string, data: unknown, secret?: { value: string; passphrase: string }) =>
  call<Catalog>("edit", { edit: { kind, data }, secret })
export const stop = (id: string) => call("input", { id }).catch(() => {})
