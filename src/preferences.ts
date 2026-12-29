import { useSyncExternalStore } from "react"
import { applyLanguage, call, desktop, t } from "./api"
import { defaults, preferencesFrom, type Prefs } from "./preferenceModel"
import type { Host } from "./model"

export type { Prefs }
const stored = (key: string) => localStorage.getItem(key)
function legacy(): Prefs {
  const old = preferencesFrom({
    theme: stored("theme"),
    language: stored("language"),
    monitor: stored("monitor") !== "false",
    font: Number(stored("font") ?? 14),
  })
  if (old.font === 14) old.terminal = {}
  if (!desktop) {
    try {
      return preferencesFrom(JSON.parse(stored("preview-preferences") ?? "null"), old)
    } catch {
      /* Use defaults. */
    }
  }
  return old
}
const listeners = new Set<() => void>()
function subscribe(callback: () => void) {
  listeners.add(callback)
  return () => {
    listeners.delete(callback)
  }
}
let prefs = legacy()
let writes = Promise.resolve()
let initialized = false
let readVersion = 0
let saving = 0
let pending: Partial<Prefs> | undefined
export const getPreferences = () => prefs
export function usePreferences() {
  return useSyncExternalStore(subscribe, getPreferences)
}

export function displayName(host: Host, mode: Prefs["redact"] = prefs.redact) {
  if (
    mode === "all" ||
    (mode === "sensitive" && host.name.toLowerCase().includes(host.address.toLowerCase()))
  )
    return t("Server") + " · " + host.id.slice(0, 5)
  return host.name || displayAddress(host, mode)
}
export function displayAddress(host: Host, mode: Prefs["redact"] = prefs.redact) {
  return mode === "none" ? host.address : "••••••"
}
function apply(next: Prefs) {
  const glassChanged = !initialized || next.glass !== prefs.glass
  prefs = next
  initialized = true
  applyLanguage(next.language)
  document.documentElement.dataset.theme = next.theme
  document.documentElement.dataset.glass = String(next.glass)
  if (desktop && glassChanged) void call("set_glass", { enabled: next.glass }).catch(() => {})
  for (const fn of listeners) fn()
}

// Save only changed groups so a concurrent change from another device is preserved.
function persist(changes: Partial<Prefs>) {
  if (!desktop) {
    localStorage.setItem("preview-preferences", JSON.stringify(prefs))
    return
  }
  if (pending) {
    Object.assign(pending, changes)
    return
  }
  pending = changes
  saving++
  writes = writes
    .then(() => {
      pending = undefined
      return call<void>("set_preferences", { changes })
    })
    .catch((e) => {
      window.dispatchEvent(new CustomEvent("preference-error", { detail: String(e) }))
    })
    .finally(() => {
      saving--
    })
}

export async function flushPreferences() {
  await writes
}

export async function loadPreferences() {
  const version = ++readVersion
  if (!desktop) {
    apply(prefs)
    return
  }
  const loaded = await call<Partial<Prefs> | null>("preferences")
  if (version !== readVersion) return
  const merged = preferencesFrom(loaded, prefs)
  apply(merged)
  if (!loaded) persist(merged)
}

export function receivePreferences(value: unknown) {
  readVersion++
  if (saving) {
    void flushPreferences()
      .then(loadPreferences)
      .catch(() => {})
    return
  }
  apply(preferencesFrom(value, prefs))
}

export function setPreference<K extends keyof Prefs>(key: K, value: Prefs[K]) {
  readVersion++
  const next = preferencesFrom({ [key]: value }, prefs)
  apply(next)
  if (key === "font" || key === "terminal") persist({ font: next.font, terminal: next.terminal })
  else persist({ [key]: next[key] })
}
export { defaults }
