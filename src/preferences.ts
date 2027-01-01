import { useSyncExternalStore } from "react"
import { applyLanguage, call, desktop, language, t } from "./api"
import { createPreferenceQueue, defaults, preferencesFrom, type Prefs } from "./preferenceModel"
import { countryFlag, type Host } from "./model.ts"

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
export const supportsGlass = !desktop || /^(Mac|Win)/.test(navigator.platform)
let prefs = legacy()
if (!supportsGlass) prefs = { ...prefs, glass: false }
let readVersion = 0
let appearanceVersion = 0
const writes = createPreferenceQueue(prefs, persist, apply, report)
export const getPreferences = () => prefs
export function usePreferences() {
  return useSyncExternalStore(subscribe, getPreferences)
}

export function displayName(host: Host, mode: Prefs["redact"] = prefs.redact) {
  const name = plainName(host, mode)
  const flag = displayFlag(host, mode)
  return flag ? flag + " " + name : name
}

export function displayFlag(host: Host, mode: Prefs["redact"]) {
  if (mode !== "none" || !prefs.regionFlags) return ""
  const flag = countryFlag(host.region ?? "")
  return flag && !host.name.startsWith(flag) ? flag : ""
}

export function plainName(host: Host, mode: Prefs["redact"] = prefs.redact) {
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
  if (desktop && prefs.language !== next.language) {
    // Remember only the launch language while the vault is still opening.
    try {
      localStorage.setItem("language", next.language)
    } catch {
      // The vault remains authoritative when browser storage is unavailable.
    }
  }
  prefs = next
  const loading = applyLanguage(next.language)
  const immediate = language
  for (const fn of listeners) fn()
  // Repaint again only if the deferred dictionaries changed the language.
  void Promise.resolve(loading)
    .then(() => {
      if (language === immediate) return
      prefs = { ...prefs }
      for (const fn of listeners) fn()
    })
    .catch(report)
}

function report(error: unknown) {
  window.dispatchEvent(new CustomEvent("preference-error", { detail: String(error) }))
}

function paint({ theme, glass }: Prefs, nativeApplied = true) {
  const { dataset } = document.documentElement
  dataset.theme = theme
  dataset.glass = String(glass)
  dataset.hud = String(nativeApplied && desktop && navigator.platform.startsWith("Mac"))
}

async function appearance(next: Prefs, animate: boolean) {
  const root = document.documentElement
  const version = ++appearanceVersion
  const change = async () => {
    if (desktop && supportsGlass) {
      try {
        await call<void>("set_glass", { enabled: next.glass, theme: next.theme })
      } catch (error) {
        throw new Error(t("Could not apply the window appearance.") + " " + String(error))
      }
    }
    if (version === appearanceVersion) paint(next)
  }
  if (!animate || document.hidden || matchMedia("(prefers-reduced-motion: reduce)").matches)
    return change()
  if (root.dataset.theme !== next.theme)
    await new Promise((resolve) => window.setTimeout(resolve, 240))
  if (typeof document.startViewTransition !== "function") {
    root.classList.add("changingAppearance")
    try {
      await change()
    } finally {
      window.setTimeout(() => root.classList.remove("changingAppearance"), 220)
    }
    return
  }
  const transition = document.startViewTransition(change)
  // A skipped animation rejects ready even though the update still runs.
  void transition.ready.catch(() => {})
  void transition.finished.catch(() => {})
  await transition.updateCallbackDone
}

// Only send changed groups so a concurrent edit on another device survives.
async function persist(changes: Partial<Prefs>, next: Prefs, previous: Prefs) {
  const changed = next.theme !== previous.theme || next.glass !== previous.glass
  try {
    if (changed) await appearance(next, true)
    if (desktop) await call<void>("set_preferences", { changes })
    else localStorage.setItem("preview-preferences", JSON.stringify(next))
  } catch (error) {
    if (changed) {
      try {
        await appearance(previous, false)
      } catch (restoreError) {
        paint(previous, false)
        report(restoreError)
      }
    }
    throw error
  }
}

export const flushPreferences = writes.flush

// The native lookup checks the persisted preference. Wait for a newly
// enabled switch to reach the vault before asking it for any addresses.
export async function regionLookupEnabled() {
  await writes.settled()
  return prefs.regionFlags && prefs.redact === "none"
}

async function install(value: unknown, version: number) {
  let next = preferencesFrom(value, prefs)
  if (!supportsGlass) next = { ...next, glass: false }
  const { dataset } = document.documentElement
  const changed = next.theme !== prefs.theme || next.glass !== prefs.glass
  // The vault already committed this snapshot. An edit made while the native
  // effect is pending must be based on it, even when it affects another field.
  writes.replace(next)
  if (changed || dataset.theme !== next.theme || dataset.glass !== String(next.glass)) {
    try {
      await appearance(next, false)
    } catch (error) {
      report(error)
      if (version !== readVersion) return loadPreferences()
      next = { ...next, glass: false }
      paint(next, false)
      writes.replace(next)
    }
  }
  if (desktop && !value && version === readVersion) writes.write(next)
}

export async function loadPreferences(): Promise<void> {
  await writes.settled()
  const version = ++readVersion
  const loaded = desktop ? await call<Partial<Prefs> | null>("preferences") : prefs
  if (version === readVersion) await install(loaded, version)
}

export function receivePreferences(value: unknown) {
  const version = ++readVersion
  if (writes.busy()) void loadPreferences().catch(report)
  else void install(value, version).catch(report)
}

export function setPreference<K extends keyof Prefs>(key: K, value: Prefs[K]) {
  if (key === "glass" && !supportsGlass) return
  readVersion++
  const next = preferencesFrom({ [key]: value }, prefs)
  if (key === "font" || key === "terminal") writes.write({ font: next.font, terminal: next.terminal })
  else writes.write({ [key]: next[key] })
}
export { defaults }
