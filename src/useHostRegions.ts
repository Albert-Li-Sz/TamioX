import { useEffect, useMemo, useState } from "react"
import { call } from "./api"
import { addressKey, makeRegionLookup, regionCode, withRegions } from "./hostRegions"
import type { Catalog } from "./model"
import { regionLookupEnabled } from "./preferences"

function useRegionSource() {
  const [version, change] = useState(0)
  useEffect(() => {
    const refresh = () => change(i => i + 1)
    window.addEventListener("region-source", refresh)
    return () => window.removeEventListener("region-source", refresh)
  }, [])
  return useMemo(() => makeRegionLookup(address => call<string>("resolve_region", { address })), [version])
}

export function useRegionalCatalog(catalog: Catalog, enabled: boolean) {
  const lookupRegion = useRegionSource()
  const [regions, setRegions] = useState(() => new Map<string, string>())
  // Status updates also replace the catalog. Only restart a batch if the set
  // of addresses needing a lookup actually changed.
  const addresses = useMemo(() => {
    if (!enabled) return ""
    const keys = new Set<string>()
    for (const host of catalog.hosts) {
      if (regionCode(host.region)) continue
      const key = addressKey(host.address)
      if (key) keys.add(key)
    }
    return [...keys].sort().join(" ")
  }, [catalog.hosts, enabled])
  useEffect(() => {
    if (!addresses) {
      setRegions((old) => old.size ? new Map() : old)
      return
    }
    let active = true
    const keys = addresses.split(" ")
    async function fill() {
      for (let i = 0; active && i < keys.length; i += 4) {
        if (!(await regionLookupEnabled()) || !active) return
        const batch = keys.slice(i, i + 4)
        const codes = await Promise.all(batch.map(lookupRegion))
        if (!active) return
        setRegions((previous) => {
          if (codes.every((code, index) => (previous.get(batch[index]) ?? "") === code)) return previous
          const next = new Map(previous)
          codes.forEach((code, index) => {
            if (code) next.set(batch[index], code)
            else next.delete(batch[index])
          })
          return next
        })
      }
    }
    void fill()
    const refresh = window.setInterval(fill, 24 * 60 * 60_000)
    return () => {
      active = false
      window.clearInterval(refresh)
    }
  }, [addresses, lookupRegion])
  return useMemo(() => enabled ? withRegions(catalog, regions) : catalog, [catalog, regions, enabled])
}
