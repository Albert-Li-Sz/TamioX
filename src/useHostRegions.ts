import { useEffect, useMemo, useState } from "react"
import { call } from "./api"
import { addressKey, makeRegionLookup, regionCode, withRegions } from "./hostRegions"
import type { Catalog } from "./model"

export const lookupRegion = makeRegionLookup((address) => call<string>("resolve_region", { address }))

export function useRegionalCatalog(catalog: Catalog, enabled: boolean) {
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
    if (!addresses) return
    let active = true
    const keys = addresses.split(" ")
    async function fill() {
      for (let i = 0; active && i < keys.length; i += 4) {
        const batch = keys.slice(i, i + 4)
        const codes = await Promise.all(batch.map(lookupRegion))
        if (!active) return
        if (!codes.some(Boolean)) continue
        setRegions((previous) => {
          const next = new Map(previous)
          codes.forEach((code, index) => {
            if (code) next.set(batch[index], code)
          })
          return next
        })
      }
    }
    void fill()
    return () => { active = false }
  }, [addresses])
  return useMemo(() => enabled ? withRegions(catalog, regions) : catalog, [catalog, regions, enabled])
}
