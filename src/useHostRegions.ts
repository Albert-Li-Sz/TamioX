import { useEffect, useMemo, useState } from "react"
import { call } from "./api"
import { makeRegionLookup, pendingRegions, withRegions } from "./hostRegions"
import type { Catalog } from "./model"
import { regionLookupEnabled } from "./preferences"

export function useRegionalCatalog(catalog: Catalog, enabled: boolean) {
  const lookupRegion = useMemo(() => makeRegionLookup(address => call<string>("resolve_region", { address })), [enabled])
  const [regions, setRegions] = useState(() => new Map<string, string>())
  const { known, addresses: missing } = useMemo(() => pendingRegions(catalog), [catalog.hosts])
  const addresses = enabled ? missing : ""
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
    return () => {
      active = false
    }
  }, [addresses, lookupRegion])
  return useMemo(() => enabled ? withRegions(catalog, new Map([...regions, ...known])) : catalog,
    [catalog, regions, known, enabled])
}
