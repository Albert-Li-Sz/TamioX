import { useEffect, useEffectEvent, useState, useLayoutEffect, useMemo, useRef } from "react"
import {
  Activity as ActivityIcon,
  Ellipsis,
  Folder,
  KeyRound,
  LoaderCircle,
  Pin,
  ShieldCheck,
  Terminal,
  TriangleAlert,
  X,
} from "lucide-react"
import { Activity } from "./Agent"
import { language, stream, t } from "./api"
import {
  countryFlag,
  osLogo,
  bytes,
  metric,
  pct,
  endpoint,
  type Catalog,
  type Host,
  type Metric,
} from "./model"
import { displayName, usePreferences } from "./preferences"
import { MonitorPanel } from "./Monitor"
import { pinStatus, useHostSelection, type HostSelection, type ServerActions } from "./ManagementControls"
import { Empty } from "./Management"
import { uptime } from "./managementModel"
import {
  currentMetrics,
  metricTargets,
  syncMetricWatches,
  type MetricSample,
  type MetricWatch,
} from "./metricWatches"
import "./management.css"

export { Empty, Manage, icons, labels } from "./Management"
export { ServerToolbar, ForwardToolbar } from "./ManagementControls"

export function useMetrics(
  catalog: Catalog,
  poll: boolean,
  background = false,
  touch?: (host: Host, banner?: string) => void,
) {
  const { interval } = usePreferences()
  const targets = useMemo(
    () => metricTargets(catalog, poll && !background, interval, endpoint),
    [catalog, poll, background, interval],
  )
  const [data, setData] = useState(() => new Map<string, MetricSample>())
  const watches = useRef(new Map<string, MetricWatch>())
  const samples = useRef(new Map<string, MetricSample>())
  const updateTimer = useRef<number | undefined>(undefined)

  const recordConnection = useEffectEvent((host: Host, banner?: string) => touch?.(host, banner))

  useEffect(() => {
    // Several servers often report at once. Redraw the grid once for that burst.
    function update(id: string, reading: Metric) {
      const watch = watches.current.get(id)
      if (!watch) return
      samples.current.set(id, { reading, signature: watch.signature })
      if (updateTimer.current !== undefined) return
      updateTimer.current = window.setTimeout(() => {
        updateTimer.current = undefined
        setData(new Map(samples.current))
      }, 125)
    }
    const removed = syncMetricWatches(watches.current, targets, {
      open: (host, onEvent) => stream("watch", crypto.randomUUID(), { host, interval }, onEvent),
      status: (id, reading) => update(id, metric(reading, samples.current.get(id)?.reading)),
      ended: (id, error) => update(id, { error: error || t("Session closed") }),
      touch: recordConnection,
    })
    if (removed.length) {
      for (const id of removed) samples.current.delete(id)
      setData(new Map(samples.current))
    }
  }, [targets, interval])

  useEffect(
    () => () => {
      watches.current.forEach((watch) => watch.stop())
      watches.current.clear()
      samples.current.clear()
      clearTimeout(updateTimer.current)
      updateTimer.current = undefined
    },
    [],
  )
  return useMemo(() => {
    const visible = currentMetrics(targets, data)
    // A removed identity has no stream to report the error to its card.
    if (poll && !background) {
      for (const host of catalog.hosts) {
        if (!targets.has(host.id) && host.auth !== "pending" && catalog.known[endpoint(host)]) {
          visible[host.id] = { error: t("Set up login") }
        }
      }
    }
    return visible
  }, [targets, data, catalog, poll, background, language])
}

function SystemBadge({ metric: m }: { metric: Metric }) {
  const ref = useRef<HTMLSpanElement>(null)
  const text = m.os + (m.uptime ? ` · ${t("Uptime")} ${uptime(m.uptime, language)}` : "")
  useLayoutEffect(() => {
    const element = ref.current!
    const label = element.querySelector("small")!
    const fit = () => {
      label.style.visibility = label.offsetWidth + 4 <= element.offsetWidth ? "visible" : "hidden"
    }
    const resize = new ResizeObserver(fit)
    resize.observe(element)
    fit()
    return () => resize.disconnect()
  }, [text])
  const url = `url("/os/${osLogo(m.os!)}.svg")`
  return (
    <span className="osBadge" title={text}>
      <i style={{ maskImage: url, WebkitMaskImage: url }} />
      <span ref={ref}>
        <small>{text}</small>
      </span>
    </span>
  )
}
export function Ring({
  value,
  title,
  cache = 0,
  hint,
}: {
  value?: number
  title: string
  cache?: number
  hint?: string
}) {
  const n = Math.min(100, Math.max(0, value ?? 0))
  return (
    <div className="gauge" title={hint}>
      <div className="ring">
        <svg viewBox="0 0 40 40" width="40" height="40" fill="none" strokeWidth="4">
          <circle cx="20" cy="20" r="18" stroke="var(--line)" />
          {cache > 0.5 && (
            <circle
              cx="20"
              cy="20"
              r="18"
              pathLength="100"
              stroke="var(--tertiary)"
              strokeDasharray={`${Math.min(100 - n, cache)} 100`}
              strokeDashoffset={-n}
            />
          )}
          {n > 0.5 && (
            <circle
              cx="20"
              cy="20"
              r="18"
              pathLength="100"
              stroke={n >= 90 ? "var(--danger)" : n >= 75 ? "var(--warning)" : "var(--good)"}
              strokeLinecap="round"
              strokeDasharray={`${n} 100`}
            />
          )}
        </svg>
        <b>{pct(value)}</b>
      </div>
      {title}
    </div>
  )
}
const tabs = ["Overview", "Processes", "Containers", "Activity"] as const

function VerifyButton({ host, act }: { host: Host; act: ServerActions }) {
  return (
    <button
      className="border"
      onClick={(e) => {
        e.stopPropagation()
        act.enable(host, () => {})
      }}
    >
      <ShieldCheck />
      {t(host.auth === "pending" ? "Set up login" : "Verify host key")}
    </button>
  )
}

function Inspector({
  host,
  close,
  act,
  catalog,
  poll,
}: {
  host: Host
  close: () => void
  act: ServerActions
  catalog: Catalog
  poll: boolean
}) {
  const [tab, setTab] = useState<(typeof tabs)[number]>("Overview")
  const { redact } = usePreferences()
  const flag = redact === "none" && countryFlag(host.name)
  const verified = host.auth !== "pending" && !!catalog.known[endpoint(host)]
  return (
    <aside className="inspector">
      <div className="inline managementInspectorHead">
        {flag && <span className="flag">{flag}</span>}
        <strong className="grow">{displayName(host, redact).toUpperCase()}</strong>
        <button className="icon" title={t("Close") + " (Esc)"} aria-label={t("Close")} onClick={close}>
          <X />
        </button>
      </div>
      <div className="segments" aria-label={t("Monitor")}>
        {tabs.map((v) => (
          <button
            className={v === tab ? "active" : ""}
            aria-pressed={v === tab}
            key={v}
            onClick={() => setTab(v)}
          >
            {t(v)}
          </button>
        ))}
      </div>
      <div className="inspectBody" key={tab}>
        {tab === "Activity" ? (
          <Activity host={host.id} catalog={catalog} />
        ) : !verified ? (
          <VerifyButton host={host} act={act} />
        ) : poll ? (
          <MonitorPanel host={host} tab={tab} onContainer={act.container} />
        ) : (
          <p className="muted">{t("Live status is off in Settings.")}</p>
        )}
      </div>
      <div className="inline managementInspectorTools">
        <button className="border" onClick={() => act.files(host)}>
          <Folder />
          {t("Files")}
        </button>
        <button className="border" onClick={() => act.monitor(host)}>
          <ActivityIcon />
          {t("Monitor")}
        </button>
        <button className="primary" onClick={() => act.open(host)}>
          <Terminal />
          {t("Terminal")}
        </button>
      </div>
    </aside>
  )
}

function usageHint(amount?: number, percent?: number) {
  if (!amount || percent == null) return undefined
  return bytes(Math.round((amount * 1024 * percent) / 100)) + " / " + bytes(amount * 1024)
}

function LiveCard({
  host,
  act,
  stat,
  verified,
  poll,
  redacted,
}: {
  host: Host
  act: ServerActions
  stat?: Metric
  verified: boolean
  poll: boolean
  redacted: boolean
}) {
  if (!verified) return <VerifyButton host={host} act={act} />
  if (!poll)
    return (
      <div className="managementStatus">
        <KeyRound />
        {t("Live status is off in Settings.")}
      </div>
    )
  if (stat?.error) {
    const message = redacted ? t("Offline") : t("Offline") + " · " + t(stat.error)
    return (
      <div className="managementStatus" title={message}>
        <TriangleAlert className="danger" />
        <span>{message}</span>
      </div>
    )
  }
  if (!stat?.os)
    return (
      <div className="managementStatus">
        <LoaderCircle className="spin" />
        {t("Connecting…")}
      </div>
    )
  return (
    <>
      <Ring value={stat.cpu} title="CPU" hint={stat.cores ? stat.cores + " " + t("Cores") : undefined} />
      <Ring value={stat.memory} cache={stat.cache} title="MEM" hint={usageHint(stat.ram, stat.memory)} />
      <Ring value={stat.disk} title="DISK" hint={usageHint(stat.capacity, stat.disk)} />
    </>
  )
}

interface HomeProps extends HostSelection {
  hosts: Host[]
  catalog: Catalog
  metrics: Record<string, Metric>
  create: () => void
  poll: boolean
}

export function Home(props: HomeProps) {
  const { hosts, catalog, metrics, act, create, poll, select } = props
  const { redact } = usePreferences()
  const { pick, context, selection, strip, overlay } = useHostSelection(hosts, props)
  const chosen = hosts.filter((h) => selection.has(h.id))
  const inspector = chosen.length === 1 ? chosen[0] : undefined
  return (
    <div className="home">
      <div className="gridScroll" onClick={() => select([])}>
        {hosts.length === 0 ? (
          <Empty kind="host" create={create} filtered={catalog.hosts.length > 0} home />
        ) : (
          <div className="cards">
            {hosts.map((h) => {
              const flag = redact === "none" && countryFlag(h.name)
              const name = displayName(h, redact).toUpperCase()
              const verified = h.auth !== "pending" && !!catalog.known[endpoint(h)]
              const m = verified && poll ? metrics[h.id] : undefined
              const state = m?.os ? "good" : m?.error ? "bad" : verified && poll ? "pending" : ""
              return (
                <article
                  key={h.id}
                  tabIndex={0}
                  aria-label={name}
                  aria-current={selection.has(h.id)}
                  className={"card server " + (selection.has(h.id) ? "highlight" : "")}
                  onClick={(e) => pick(h.id, e)}
                  onDoubleClick={(e) => {
                    if (!(e.target as Element).closest("button")) act.open(h)
                  }}
                  onKeyDown={(e) => {
                    if (e.target !== e.currentTarget) return
                    if (e.key === "Enter") act.open(h)
                    if (e.key === " ") {
                      e.preventDefault()
                      pick(h.id, e)
                    }
                  }}
                  onContextMenu={(e) => context(h, e)}
                >
                  <div className="cardHead">
                    <i
                      className={"dot " + state}
                      title={
                        state && t(state === "good" ? "Live" : state === "bad" ? "Offline" : "Connecting…")
                      }
                    />
                    {flag && <span className="flag">{flag}</span>}
                    <strong title={name}>{name}</strong>
                    {h.pinned && (
                      <span className="managementPin" title={pinStatus()}>
                        <Pin />
                      </span>
                    )}
                    {m?.os && <SystemBadge metric={m} />}
                    <span className="grow" />
                    <button
                      className="icon"
                      title={t("Open Terminal")}
                      aria-label={t("Terminal")}
                      onClick={(e) => {
                        e.stopPropagation()
                        act.open(h)
                      }}
                    >
                      <Terminal />
                    </button>
                    <button
                      className="icon"
                      title={t("Actions")}
                      onClick={(e) => {
                        e.stopPropagation()
                        act.more(h)
                      }}
                    >
                      <Ellipsis />
                    </button>
                  </div>
                  <div className="gauges">
                    <LiveCard
                      host={h}
                      stat={m}
                      verified={verified}
                      act={act}
                      poll={poll}
                      redacted={redact !== "none"}
                    />
                  </div>
                </article>
              )
            })}
          </div>
        )}
      </div>
      {strip}
      {overlay}
      {inspector && (
        <Inspector
          key={JSON.stringify([inspector.id, endpoint(inspector), catalog.known[endpoint(inspector)]])}
          host={inspector}
          act={act}
          catalog={catalog}
          poll={poll}
          close={() => select([])}
        />
      )}
    </div>
  )
}
