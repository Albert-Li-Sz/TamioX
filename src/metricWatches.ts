import type { JobEvent } from "./api"
import type { Catalog, Host, Metric } from "./model"

function hasSshCapability(host: Host) {
  const values = host.protocols?.length ? host.protocols : [host.protocol ?? "ssh"]
  return values.includes("ssh") || host.protocol === "ssh"
}

function sshRoute(host: Host): Host {
  const connection = host.connections?.find((item) => item.protocol === "ssh")
  return {
    ...host,
    protocol: "ssh",
    port: connection?.port || (host.protocol === "ssh" ? host.port : 22),
    folder: connection?.folder ?? (host.protocol === "ssh" ? host.folder : ""),
    username: connection?.username ?? (host.protocol === "ssh" ? host.username : ""),
    auth: connection?.auth ?? (host.protocol === "ssh" ? host.auth : "password"),
    identity: connection?.identity ?? (host.protocol === "ssh" ? host.identity : ""),
  }
}

type Targets = Map<string, { host: Host; signature: string }>
export type MetricSample = { reading: Metric; signature: string }

export interface MetricWatch {
  signature: string
  update: (host: Host, handlers: Handlers) => void
  stop: () => void
}

interface Handlers {
  open: (id: string, onEvent: (event: JobEvent) => void) => () => void
  status: (id: string, reading: string) => void
  ended: (id: string, error: string) => void
  touch: (host: Host, banner?: string) => void
}

export function metricTargets(
  catalog: Catalog,
  overview: boolean,
  _interval: number,
  endpoint: (host: Host) => string,
) {
  const desired: Targets = new Map()
  const identities = new Map(
    catalog.identities.map((i) => [i.id, [i.id, i.auth, i.username, i.publicKey, i.agentSocket, i.agentKey]]),
  )
  // Use the native ordering when available. The list excludes identities
  // whose credentials or device permissions are missing.
  const automatic = catalog.automaticIdentities
    ? catalog.automaticIdentities.map((id) => identities.get(id)).filter(Boolean)
    : catalog.identities.filter((i) => i.automatic).map((i) => [i.name, identities.get(i.id)])
  for (const host of catalog.hosts) {
    if (!hasSshCapability(host)) continue
    const sshHost = sshRoute(host)
    if (!overview && !host.pinned) continue
    const address = endpoint(sshHost)
    const fingerprint = catalog.known[address]
    if (!fingerprint || sshHost.auth === "pending") continue
    if (sshHost.auth === "identity" && !identities.has(sshHost.identity)) continue
    if (sshHost.auth === "auto" && !automatic.length) continue

    // Recording a connection also reloads the catalog. Exclude timestamps,
    // banners, labels and other edits that do not affect the connection.
    const signature = JSON.stringify([
      address,
      fingerprint,
      sshHost.username,
      sshHost.auth,
      sshHost.agentSocket,
      sshHost.agentKey,
      sshHost.proxy,
      sshHost.auth === "auto" ? automatic : identities.get(sshHost.identity),
    ])
    desired.set(host.id, { host: sshHost, signature })
  }
  return desired
}

// React renders a changed catalog before the old streams are stopped.
// Never label an old reading with the new host's name or address.
export function currentMetrics(targets: Targets, samples: Map<string, MetricSample>) {
  const result: Record<string, Metric> = Object.create(null)
  for (const [id, sample] of samples) {
    if (targets.get(id)?.signature === sample.signature) result[id] = sample.reading
  }
  return result
}

// A pin and an overview card share one stream. A change in which of them
// needs the stream must not restart SSH or reset the network counters.
export function syncMetricWatches(watches: Map<string, MetricWatch>, desired: Targets, handlers: Handlers) {
  const removed: string[] = []
  for (const [id, watch] of watches) {
    if (desired.get(id)?.signature !== watch.signature) {
      watch.stop()
      watches.delete(id)
      removed.push(id)
    }
  }
  for (const [id, { host, signature }] of desired) {
    const current = watches.get(id)
    if (current) current.update(host, handlers)
    else watches.set(id, openWatch(host, signature, handlers))
  }
  return removed
}

function openWatch(host: Host, signature: string, handlers: Handlers): MetricWatch {
  let stopped = false
  let recorded = false
  let failures = 0
  let emptyRounds = 0
  let retry: ReturnType<typeof setTimeout> | undefined
  let cancel: () => void
  function connect() {
    if (stopped) return
    let ended = false
    let empty = false
    let banner: string | undefined
    recorded = false
    cancel = handlers.open(host.id, (event) => {
      if (stopped || ended) return
      if (event.type === "end") {
        ended = true
        handlers.ended(host.id, event.value)
        const seconds = empty ? Math.max(1, 5 * emptyRounds++) : 5 * ++failures
        retry = setTimeout(connect, Math.min(seconds, 30) * 1000)
        return
      }
      if (event.type !== "banner" && event.type !== "status") return
      if (event.type === "status" && event.value === "sample-error") {
        empty = true
        return
      }
      if (event.type === "banner") {
        banner = event.value || undefined
        failures = 0
      }
      // A banner is emitted after authentication. A server pinned while
      // its overview stream is already running gets its next sample here.
      if (host.pinned && !recorded) {
        recorded = true
        handlers.touch(host, banner)
      }
      if (event.type === "status") {
        failures = 0
        emptyRounds = 0
        handlers.status(host.id, event.value)
      }
    })
  }
  connect()
  return {
    signature,
    update(next, latest) {
      host = next
      // The backend adjusts the current timer in place. A future reconnect
      // must use the latest interval as well.
      handlers = latest
      if (!host.pinned) recorded = false
    },
    stop() {
      stopped = true
      clearTimeout(retry)
      cancel()
    },
  }
}
