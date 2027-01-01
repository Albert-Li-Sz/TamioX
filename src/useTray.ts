import { useEffect, useMemo, useRef } from "react"
import { call, desktop, language as resolvedLanguage, t } from "./api"
import { countryFlag, endpoint, type Catalog, type Metric } from "./model"
import { usePreferences } from "./preferences"
import type { Shell } from "./Terminal"
import { reservedNativeBindings } from "./terminalKeyboard"
import { trayEntries, trayReading, trayShortcuts } from "./trayModel"

function useNativeSidebar(language: string) {
  useEffect(() => {
    if (!desktop || !navigator.platform.startsWith("Mac")) return
    const { dataset } = document.documentElement
    let revision = 0
    let blocked: boolean | undefined
    function refresh(force = false) {
      const hidden = !!document.querySelector("dialog[open]") || !document.querySelector(".appSidebar")
      if (!force && blocked === hidden) return
      blocked = hidden
      const current = ++revision
      void call<number>("native_sidebar", { label: t("Toggle Sidebar"), blocked }).then(
        (mode) => {
          if (revision !== current) return
          dataset.nativeSidebar = String(mode > 0)
          dataset.listSize = mode === 1 ? "small" : mode === 3 ? "large" : "medium"
        },
        (error) => {
          if (revision !== current) return
          observer.disconnect()
          window.removeEventListener("focus", focus)
          delete dataset.nativeSidebar
          window.dispatchEvent(new CustomEvent("preference-error", { detail: String(error) }))
        },
      )
    }
    // Observe dialog removal as well as opening. A React unmount may remove
    // the element before its close event could reach the document.
    const observer = new MutationObserver((changes) => {
      const affected = changes.some(
        (change) =>
          change.type === "attributes" ||
          [...change.addedNodes, ...change.removedNodes].some(
            (node) =>
              node instanceof Element &&
              (node.matches("dialog, .layout, .appSidebar") || node.querySelector("dialog, .appSidebar")),
          ),
      )
      if (affected) refresh()
    })
    observer.observe(document.body, { childList: true, subtree: true, attributeFilter: ["open"] })
    const focus = () => refresh(true)
    window.addEventListener("focus", focus)
    refresh()
    return () => {
      ++revision
      observer.disconnect()
      window.removeEventListener("focus", focus)
    }
  }, [language])
}

function labels() {
  const mac = navigator.platform.startsWith("Mac")
  return {
    open: t("Open TamioX"),
    local: t("New Local Terminal"),
    sessions: t("Sessions"),
    servers: t("Servers"),
    manage: t("Manage Servers…"),
    settings: t("Settings…"),
    quit: t("Quit TamioX"),
    pin: mac ? t("Show in Menu Bar") : t("Pin to Tray"),
    unpin: mac ? t("Remove from Menu Bar") : t("Remove from Tray"),
    terminal: t("Terminal"),
    monitor: t("Monitor"),
    gauges: [t("CPU"), t("MEM"), t("DISK")],
  }
}

export function useTray(
  catalog: Catalog,
  metrics: Record<string, Metric>,
  shells: Shell[],
  terminalActive = false,
) {
  const { regionFlags, redact, theme, terminal } = usePreferences()
  useNativeSidebar(resolvedLanguage)
  const layout = useMemo(
    () => ({
      labels: labels(),
      theme,
      language: resolvedLanguage,
      pinOrder: catalog.pinOrder,
      shortcuts: trayShortcuts(terminalActive, reservedNativeBindings(terminal)),
      ...trayEntries(
        catalog,
        shells,
        redact,
        resolvedLanguage,
        t,
        regionFlags ? countryFlag : () => "",
        navigator.platform.startsWith("Mac"),
      ),
    }),
    [catalog, shells, redact, regionFlags, resolvedLanguage, theme, terminal, terminalActive],
  )
  const layoutKey = useMemo(() => JSON.stringify(layout), [layout])
  const pinned = useMemo(() => {
    const servers = new Map(layout.servers.map((s) => [s.id, s]))
    return catalog.hosts
      .filter((h) => h.pinned)
      .map((h) => ({ server: servers.get(h.id)!, trusted: !!catalog.known[endpoint(h)] }))
  }, [catalog, layout.servers])
  const previous = useRef({ layout: "", readings: "" })
  useEffect(() => {
    if (!desktop) return
    const readings = pinned.map(({ server, trusted }) => trayReading(server, metrics[server.id], trusted, t))
    const next = { layout: layoutKey, readings: JSON.stringify(readings) }
    const changed = previous.current.layout !== next.layout
    if (!changed && previous.current.readings === next.readings) return
    previous.current = next
    // Live samples should not replace an open menu or republish the whole catalog.
    void call("update_tray", { layout: changed ? layout : null, readings }).catch(() => {
      if (previous.current === next) previous.current = { layout: "", readings: "" }
    })
  }, [layout, layoutKey, metrics, pinned])
}
