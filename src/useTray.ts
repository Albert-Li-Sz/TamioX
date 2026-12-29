import { useEffect, useMemo, useRef } from "react"
import { call, desktop, language as resolvedLanguage, t } from "./api"
import { countryFlag, endpoint, type Catalog, type Metric } from "./model"
import { usePreferences } from "./preferences"
import type { Shell } from "./Terminal"
import { reservedNativeBindings } from "./terminalKeyboard"
import { trayEntries, trayReading } from "./trayModel"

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
  const { language, redact, theme, terminal } = usePreferences()
  const layout = useMemo(
    () => ({
      labels: labels(),
      theme,
      language: resolvedLanguage,
      shortcuts: reservedNativeBindings(terminalActive ? terminal : {}),
      ...trayEntries(catalog, shells, redact, resolvedLanguage, t, countryFlag),
    }),
    [catalog, shells, redact, language, theme, terminal, terminalActive],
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
