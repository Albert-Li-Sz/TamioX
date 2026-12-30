import { memo, useEffect, useEffectEvent, useState, useLayoutEffect, useMemo, useRef, type ReactNode } from "react"
import { gsap } from "gsap"
import {
  Activity as ActivityIcon,
  Ellipsis,
  Folder,
  KeyRound,
  LoaderCircle,
  Monitor as MonitorIcon,
  Pin,
  Search,
  ShieldCheck,
  Terminal,
  TriangleAlert,
  X,
} from "lucide-react"
import { Activity } from "./Agent"
import { call, language, stream, t } from "./api"
import {
  countryFlag,
  desktopProtocols,
  enabledProtocols,
  fileProtocols,
  hostForProtocol,
  osLogo,
  metric,
  endpoint,
  protocolNames,
  protocolsForCategory,
  type Catalog,
  type Host,
  type Metric,
  type Protocol,
} from "./model"
import { displayName, usePreferences } from "./preferences"
import { MonitorPanel, useDedicatedMetrics } from "./Monitor"
import { metricBytes, recordTrend } from "./monitorModel"
import { Ring } from "./MetricRing"
import { pinStatus, useHostSelection, type HostSelection, type ServerActions } from "./ManagementControls"
import { Empty } from "./Management"
import {
  cardColumns,
  cardError,
  cardState,
  cardWindow,
  hasReading,
  loginMissing,
  offlineReading,
  opensCard,
  reflowTop,
  usageHint,
} from "./homeModel"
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
export { Ring }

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
      const previous = samples.current.get(id)
      if (!reading.error && reading.time != null) {
        const history = previous?.signature === watch.signature ? previous.reading.history : undefined
        reading.history = recordTrend(history ?? [], reading, reading.time)
      }
      samples.current.set(id, { reading, signature: watch.signature })
      if (updateTimer.current !== undefined) return
      updateTimer.current = window.setTimeout(() => {
        updateTimer.current = undefined
        setData(new Map(samples.current))
      }, 250)
    }
    const removed = syncMetricWatches(watches.current, targets, {
      open: (host, onEvent) => stream("watch", crypto.randomUUID(), { host, interval }, onEvent),
      status: (id, reading) => {
        const previous = samples.current.get(id)?.reading
        update(id, metric(reading, previous?.error ? undefined : previous))
      },
      ended: (id, error) =>
        update(id, offlineReading(samples.current.get(id)?.reading, error || "Session closed")),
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
        const sshHost = hostForProtocol(host, "ssh")
        if (!targets.has(host.id) && sshHost.auth !== "pending" && catalog.known[endpoint(sshHost)]) {
          visible[host.id] = { error: t("Set up login") }
        }
      }
    }
    return visible
  }, [targets, data, catalog, poll, background, language])
}

type FileSpaceSample = { capacity: number; used: number; error?: string }
const fileSpaceKey = (host: string, protocol: Protocol) => `${host}:${protocol}`

function useFileSpaces(hosts: Host[]) {
  const [spaces, setSpaces] = useState<Record<string, FileSpaceSample>>({})
  const requests = useRef(new Map<string, string>())
  const targets = useMemo(
    () =>
      hosts.flatMap((host) =>
        enabledProtocols(host)
          .filter((protocol) => fileProtocols.has(protocol) && protocol !== "ssh")
          .map((protocol) => {
            const selected = hostForProtocol(host, protocol)
            return {
              key: fileSpaceKey(host.id, protocol),
              id: host.id,
              protocol,
              address: selected.address,
              port: selected.port,
              folder: selected.folder,
              webdavScheme: selected.connections?.find((connection) => connection.protocol === "webdav")?.webdavScheme,
            }
          }),
      ),
    [hosts],
  )
  useEffect(() => {
    const active = new Set(targets.map((target) => target.key))
    setSpaces((current) => {
      const next = Object.fromEntries(Object.entries(current).filter(([key]) => active.has(key)))
      return Object.keys(next).length === Object.keys(current).length ? current : next
    })
    for (const target of targets) {
      const signature = JSON.stringify(target)
      if (requests.current.get(target.key) === signature) continue
      requests.current.set(target.key, signature)
      void call<FileSpaceSample>("file_space", { host: target.id, protocol: target.protocol })
        .then((space) => {
          if (requests.current.get(target.key) !== signature) return
          setSpaces((current) => ({ ...current, [target.key]: space }))
        })
        .catch((error: unknown) => {
          if (requests.current.get(target.key) !== signature) return
          const message = error instanceof Error ? error.message : String(error)
          setSpaces((current) => ({
            ...current,
            [target.key]: { capacity: 0, used: 0, error: message || "File capacity query failed" },
          }))
        })
    }
    for (const key of requests.current.keys()) {
      if (!active.has(key)) requests.current.delete(key)
    }
  }, [targets])
  return spaces
}

function useResolvedRegions(hosts: Host[]) {
  const [regions, setRegions] = useState<Record<string, string>>({})
  const requests = useRef(new Map<string, string>())
  const targets = useMemo(
    () => hosts.map((host) => ({ id: host.id, address: host.address.trim() })),
    [hosts],
  )
  useEffect(() => {
    const active = new Set(targets.map((target) => target.id))
    for (const target of targets) {
      if (!target.address || requests.current.get(target.id) === target.address) continue
      requests.current.set(target.id, target.address)
      void call<string>("resolve_region", { address: target.address })
        .then((region) => {
          if (requests.current.get(target.id) === target.address && region) {
            setRegions((current) => ({ ...current, [target.id]: region }))
          }
        })
        .catch(() => {})
    }
    for (const id of requests.current.keys()) {
      if (!active.has(id)) requests.current.delete(id)
    }
  }, [targets])
  return regions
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
const tabs = ["Overview", "Processes", "Containers", "Activity"] as const
type Tab = (typeof tabs)[number]

// The workspace unmounts Home when a session opens. Keep only presentation
// state in this window, without retaining any server data or subscriptions.
const homePosition: { top: number; tab: Tab } = { top: 0, tab: "Overview" }

export function SlidingSegments({
  children,
  className = "",
  "aria-label": label,
}: {
  children: ReactNode
  className?: string
  "aria-label"?: string
}) {
  const ref = useRef<HTMLDivElement>(null)
  useLayoutEffect(() => {
    const bar = ref.current!
    function position() {
      const active = bar.querySelector<HTMLButtonElement>("button.active")
      if (!active || !bar.clientWidth) return
      const { offsetLeft: x, offsetTop: y, offsetWidth: width, offsetHeight: height } = active
      bar.style.setProperty("--tab-x", x + "px")
      bar.style.setProperty("--tab-y", y + "px")
      bar.style.setProperty("--tab-width", width + "px")
      bar.style.setProperty("--tab-height", height + "px")
      if (x < bar.scrollLeft) bar.scrollLeft = x - 2
      else if (x + width > bar.scrollLeft + bar.clientWidth) bar.scrollLeft = x + width - bar.clientWidth + 2
    }
    const observer = new ResizeObserver(position)
    function observeButtons() {
      observer.disconnect()
      observer.observe(bar)
      for (const button of bar.querySelectorAll("button")) observer.observe(button)
      position()
    }
    observeButtons()
    const changes = new MutationObserver(observeButtons)
    changes.observe(bar, { subtree: true, childList: true, attributeFilter: ["class"] })
    return () => {
      observer.disconnect()
      changes.disconnect()
    }
  }, [])
  return (
    <div className={"segments slidingSegments " + className} ref={ref} aria-label={label}>
      {children}
    </div>
  )
}

function LoginButton({ host, act, edit }: { host: Host; act: ServerActions; edit?: (host: Host) => void }) {
  const missing = edit && host.auth !== "pending"
  const button = (
    <button
      className="border"
      onClick={(e) => {
        e.stopPropagation()
        if (edit) edit(host)
        else act.enable(host, () => {})
      }}
    >
      {!missing && (edit ? <KeyRound /> : <ShieldCheck />)}
      {t(missing ? "Edit Server" : host.auth === "pending" ? "Set up login" : "Verify host key")}
    </button>
  )
  if (!missing) return button
  const hint = t("Add a password or key to see live status.")
  return (
    <div className="managementStatus missingLogin">
      <span title={hint}>{hint}</span>
      {button}
    </div>
  )
}

function fileSpaceMetric(space?: FileSpaceSample): Metric | undefined {
  if (!space || space.error || !Number.isFinite(space.capacity) || space.capacity <= 0) return undefined
  const used = Math.max(0, Math.min(space.used, space.capacity))
  return {
    disk: (used / space.capacity) * 100,
    capacity: space.capacity / 1024,
    diskUsed: used / 1024,
  }
}

function FileWorkspaceAction({ host, act, fileSpace }: { host: Host; act: ServerActions; fileSpace?: FileSpaceSample }) {
  if (fileSpace?.error) {
    return (
      <div className="managementStatus fileWorkspaceError" title={fileSpace.error}>
        <TriangleAlert className="danger" />
        <span>
          <strong>{t("Capacity unavailable")}</strong>
          <small>{t(fileSpace.error)}</small>
        </span>
      </div>
    )
  }
  return (
    <button className="border cardWorkspaceAction" onClick={() => act.files(host)}>
      <Folder />
      {t("Files")}
    </button>
  )
}

function Inspector({
  host,
  close,
  act,
  catalog,
  poll,
  edit,
  stat,
  fileSpace,
  region,
}: {
  host: Host
  close: () => void
  act: ServerActions
  catalog: Catalog
  poll: boolean
  edit: (host: Host) => void
  stat?: Metric
  fileSpace?: FileSpaceSample
  region?: string
}) {
  const [tab, setTab] = useState<Tab>(homePosition.tab)
  const { redact } = usePreferences()
  const name = displayName(host, redact)
  const flag = redact === "none" && countryFlag(region ?? host.region ?? "")
  const displayProtocol = host.protocol ?? "ssh"
  const verified =
    host.auth !== "pending" &&
    (displayProtocol !== "ssh" || !!catalog.known[endpoint(host)])
  const missing = loginMissing(host, catalog.identities)
  const fileStat =
    fileProtocols.has(displayProtocol) && displayProtocol !== "ssh"
      ? fileSpaceMetric(fileSpace) || (fileSpace?.error ? { error: "File capacity query failed" } : undefined)
      : stat
  return (
    <aside className="inspector">
      <div className="inline managementInspectorHead">
        {flag && <span className="flag">{flag}</span>}
        <strong className="grow" title={name}>
          {name.toUpperCase()}
        </strong>
        <button className="icon" title={t("Close") + " (Esc)"} aria-label={t("Close")} onClick={close}>
          <X />
        </button>
      </div>
      <SlidingSegments aria-label={t("Monitor")}>
        {tabs.map((v) => (
          <button
            className={v === tab ? "active" : ""}
            aria-pressed={v === tab}
            key={v}
            onClick={() => {
              homePosition.tab = v
              setTab(v)
            }}
          >
            {t(v)}
          </button>
        ))}
      </SlidingSegments>
      <div
        className="inspectBody"
        key={JSON.stringify([tab, host.id, displayProtocol, endpoint(host), catalog.known[endpoint(host)]])}
      >
        {tab === "Activity" ? (
          <Activity host={host.id} catalog={catalog} />
        ) : !verified || missing ? (
          <LoginButton host={host} act={act} edit={missing ? edit : undefined} />
        ) : desktopProtocols.has(displayProtocol) ? (
          <button className="border cardWorkspaceAction" onClick={() => act.desktop(host)}>
            <MonitorIcon />
            {t("Enter desktop")}
          </button>
        ) : fileProtocols.has(displayProtocol) && displayProtocol !== "ssh" ? (
          fileStat?.disk != null ? (
            <Ring
              value={fileStat.disk}
              title="DISK"
              hint={usageHint(fileStat.capacity, fileStat.diskUsed, 1024, metricBytes)}
            />
          ) : (
            <FileWorkspaceAction host={host} act={act} fileSpace={fileSpace} />
          )
        ) : displayProtocol !== "ssh" ? (
          <p className="managementStatus muted">{t("This host has no source data for the selected protocol.")}</p>
        ) : poll ? (
          <MonitorPanel host={host} tab={tab} onContainer={act.container} background={stat} />
        ) : (
          <p className="muted">{t("Live status is off in Settings.")}</p>
        )}
      </div>
      <div className="inline managementInspectorTools">
        <button className="border" onClick={() => act.files(host)}>
          <Folder />
          {t("Files")}
        </button>
        {protocolsForCategory(host, "desktop").length > 0 && (
          <button className="border" onClick={() => act.desktop(host)}>
            <MonitorIcon />
            {t("Desktop")}
          </button>
        )}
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

function LiveCard({
  host,
  protocol,
  act,
  stat,
  verified,
  poll,
  offline,
  edit,
  fileSpace,
}: {
  host: Host
  protocol: Protocol
  act: ServerActions
  stat?: Metric
  verified: boolean
  poll: boolean
  offline?: string
  edit?: (host: Host) => void
  fileSpace?: FileSpaceSample
}) {
  if (!verified || edit) return <LoginButton host={host} act={act} edit={edit} />
  if (desktopProtocols.has(protocol)) {
    return (
      <button className="border cardWorkspaceAction" onClick={() => act.desktop(host)}>
        <MonitorIcon />
        {t("Enter desktop")}
      </button>
    )
  }
  if (fileProtocols.has(protocol) && protocol !== "ssh") {
    const fileStat = fileSpaceMetric(fileSpace)
    if (fileStat?.disk != null)
      return (
        <Ring
          value={fileStat.disk}
          title="DISK"
          hint={usageHint(fileStat.capacity, fileStat.diskUsed, 1024, metricBytes)}
        />
      )
    return <FileWorkspaceAction host={host} act={act} fileSpace={fileSpace} />
  }
  if (protocol !== "ssh")
    return <div className="managementStatus muted">{t("This host has no source data for the selected protocol.")}</div>
  if (!poll)
    return (
      <div className="managementStatus">
        <KeyRound />
        {t("Live status is off in Settings.")}
      </div>
    )
  if (offline && !hasReading(stat)) {
    return (
      <div className="managementStatus" title={offline}>
        <TriangleAlert className="danger" />
        <span>{offline}</span>
      </div>
    )
  }
  if (!hasReading(stat))
    return (
      <div className="managementStatus">
        <LoaderCircle className="spin" />
        {t("Connecting…")}
      </div>
    )
  return (
    <>
      <Ring value={stat.cpu} title="CPU" hint={stat.cores ? stat.cores + " " + t("Cores") : undefined} />
      <Ring
        value={stat.memory}
        cache={stat.cache}
        title="MEM"
        hint={usageHint(stat.ram, stat.ramUsed, 1000, metricBytes)}
      />
      <Ring
        value={stat.disk}
        title="DISK"
        hint={usageHint(stat.capacity, stat.diskUsed, 1024, metricBytes)}
      />
    </>
  )
}

// Metric streams update one host at a time. Keeping the card memoized avoids
// repainting all other gauges when a single stream reports a new sample.
const MemoLiveCard = memo(LiveCard, (previous, next) =>
  previous.stat === next.stat &&
  previous.protocol === next.protocol &&
  previous.verified === next.verified &&
  previous.poll === next.poll &&
  previous.offline === next.offline &&
  previous.fileSpace === next.fileSpace &&
  previous.edit === next.edit &&
  previous.act === next.act,
)

interface HomeProps extends HostSelection {
  hosts: Host[]
  catalog: Catalog
  metrics: Record<string, Metric>
  create: () => void
  poll: boolean
  search: string
  group: string
  edit: (host: Host) => void
}

function NoServers({ group, search }: { group: string; search: string }) {
  const text = group ? t("No servers in {group} match “{query}”") : t("No servers match “{query}”")
  const title = text.replace(/\{(query|group)\}/g, (_, key) => (key === "group" ? group : search.trim()))
  return (
    <div className="empty card noServers">
      <Search />
      <strong title={title}>{title}</strong>
    </div>
  )
}

function useCardWindow(count: number) {
  const ref = useRef<HTMLDivElement>(null)
  const reposition = useRef<number | null>(null)
  const [view, setView] = useState(() => cardWindow(count, 0, 600, homePosition.top))
  useLayoutEffect(() => {
    const grid = ref.current!
    const cards = grid.querySelector<HTMLElement>(".cards")
    if (!cards) return
    let columns = 0
    const measure = () => {
      const width = cards.getBoundingClientRect().width
      if (!width) return
      const nextColumns = cardColumns(width)
      let top = Math.max(0, grid.scrollTop)
      const changed = !!columns && columns !== nextColumns
      if (changed) {
        const selected = cards.querySelector<HTMLElement>(".highlight")?.dataset.index
        top = reflowTop(
          homePosition.top,
          grid.clientHeight,
          columns,
          nextColumns,
          selected == null ? undefined : Number(selected),
        )
        reposition.current = top
      }
      columns = nextColumns
      homePosition.top = top
      grid.classList.toggle("scrolled", top > 0)
      const next = cardWindow(count, width, grid.clientHeight, top)
      setView((prev) =>
        !changed &&
        prev.start === next.start &&
        prev.end === next.end &&
        prev.before === next.before &&
        prev.after === next.after
          ? prev
          : next,
      )
    }
    grid.scrollTop = homePosition.top
    measure()
    const resize = new ResizeObserver(measure)
    resize.observe(grid)
    grid.addEventListener("scroll", measure, { passive: true })
    return () => {
      resize.disconnect()
      grid.removeEventListener("scroll", measure)
    }
  }, [count])
  useLayoutEffect(() => {
    // A narrower grid may need a scroll position beyond the old grid's end.
    // Wait for React to commit the taller spacer before restoring the anchor.
    if (reposition.current == null) return
    ref.current!.scrollTop = reposition.current
    homePosition.top = ref.current!.scrollTop
    reposition.current = null
  }, [view])
  return { ref, ...view }
}

export function Home(props: HomeProps) {
  const { hosts, catalog, metrics, act, create, poll, select, edit, search, group } = props
  const { redact } = usePreferences()
  const { pick, context, selection, strip, overlay } = useHostSelection(hosts, props)
  const dedicated = useDedicatedMetrics(catalog.hosts, catalog.known)
  const fileSpaces = useFileSpaces(hosts)
  const regions = useResolvedRegions(hosts)
  const chosen = hosts.filter((h) => selection.has(h.id))
  const inspector = chosen.length === 1 ? chosen[0] : undefined
  const view = useCardWindow(hosts.length)
  const animatedCards = useRef(new Set<string>())
  const animation = useRef<gsap.core.Tween | undefined>(undefined)
  useLayoutEffect(() => {
    const grid = view.ref.current
    if (!grid || window.matchMedia("(prefers-reduced-motion: reduce)").matches) return
    const cards = Array.from(grid.querySelectorAll<HTMLElement>(".server")).filter((card) => {
      const id = card.dataset.host
      return !!id && !animatedCards.current.has(id)
    })
    if (!cards.length) return
    cards.forEach((card) => {
      if (card.dataset.host) animatedCards.current.add(card.dataset.host)
    })
    animation.current?.kill()
    animation.current = gsap.fromTo(
      cards,
      { autoAlpha: 0, y: 8 },
      {
        autoAlpha: 1,
        y: 0,
        duration: 0.28,
        stagger: 0.018,
        ease: "power2.out",
        overwrite: "auto",
      },
    )
    return () => {
      animation.current?.kill()
    }
  }, [view.ref, view.start, view.end])
  useLayoutEffect(() => {
    if (!inspector) homePosition.tab = "Overview"
  }, [inspector])
  return (
    <div className="home">
      <div ref={view.ref} className="gridScroll" onClick={() => select([])}>
        {hosts.length === 0 ? (
          catalog.hosts.length ? (
            <NoServers group={group} search={search} />
          ) : (
            <Empty kind="host" create={create} filtered={false} home />
          )
        ) : (
          <div className="cards" style={{ paddingTop: view.before, paddingBottom: view.after }}>
            {hosts.slice(view.start, view.end).map((h, i) => {
              const label = displayName(h, redact)
              const name = label.toUpperCase()
              const region = h.region ?? regions[h.id] ?? ""
              const flag = redact !== "all" && countryFlag(region)
              const displayProtocol = h.protocol ?? "ssh"
              const verified =
                h.auth !== "pending" &&
                (displayProtocol !== "ssh" || !!catalog.known[endpoint(h)])
              const missing = loginMissing(h, catalog.identities)
              const live = enabledProtocols(h).includes("ssh") && (poll || dedicated.has(h.id))
              const fileSpace = fileSpaces[fileSpaceKey(h.id, displayProtocol)]
              const fileMetric =
                fileSpaceMetric(fileSpace) ||
                (fileSpace?.error ? { error: "File capacity query failed" } : undefined)
              const m = verified && !missing
                ? (fileProtocols.has(displayProtocol) && displayProtocol !== "ssh"
                    ? fileMetric
                    : live
                      ? (dedicated.get(h.id) ?? metrics[h.id])
                      : undefined)
                : undefined
              const fileActive = fileProtocols.has(displayProtocol) && displayProtocol !== "ssh" && verified && !missing
              const state = cardState(verified && !missing && (live || fileActive), m)
              const reason = m?.error && cardError(m.error, redact)
              const offline =
                state === "bad" ? [t("Offline"), reason && t(reason)].filter(Boolean).join(" · ") : undefined
              return (
                <article
                  key={h.id}
                  data-index={view.start + i}
                  data-host={h.id}
                  tabIndex={0}
                  aria-label={name}
                  aria-current={selection.has(h.id)}
                  className={"card server " + (selection.has(h.id) ? "highlight" : "")}
                  onClick={(e) => pick(h.id, e)}
                  onDoubleClick={(e) => {
                    if (opensCard(e) && !(e.target as Element).closest("button")) act.open(h)
                  }}
                  onKeyDown={(e) => {
                    if (e.target !== e.currentTarget) return
                    if (e.key === "Enter") act.open(h)
                    if (e.key === " ") {
                      e.preventDefault()
                      pick(h.id, e)
                    }
                  }}
                  onContextMenu={(e) => {
                    if (chosen.length > 1) context(h, e)
                    else act.more(h, e)
                  }}
                >
                  <div className="cardHead">
                    {flag && <span className="flag">{flag}</span>}
                    <strong title={name}>{name}</strong>
                    {displayProtocol !== "ssh" && (
                      <span className="managementTag" title={t("Display protocol")}>
                        {t(protocolNames[displayProtocol])}
                      </span>
                    )}
                    <i
                      className={"dot " + state}
                      title={offline || (state && t(state === "good" ? "Live" : "Connecting…"))}
                    />
                    {h.pinned && (
                      <span className="managementPin" title={pinStatus()}>
                        <Pin />
                      </span>
                    )}
                    {m?.os && <SystemBadge metric={m} />}
                    <span className="grow" />
                    {displayProtocol === "ssh" ? (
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
                    ) : desktopProtocols.has(displayProtocol) ? (
                      <button
                        className="icon"
                        title={t("Enter desktop")}
                        aria-label={t("Desktop")}
                        onClick={(e) => {
                          e.stopPropagation()
                          act.desktop(h)
                        }}
                      >
                        <MonitorIcon />
                      </button>
                    ) : fileProtocols.has(displayProtocol) ? (
                      <button
                        className="icon"
                        title={t("Files")}
                        aria-label={t("Files")}
                        onClick={(e) => {
                          e.stopPropagation()
                          act.files(h)
                        }}
                      >
                        <Folder />
                      </button>
                    ) : null}
                    <button
                      className="icon"
                      title={t("Actions")}
                      aria-label={t("Actions")}
                      aria-haspopup="menu"
                      onClick={(e) => {
                        e.stopPropagation()
                        act.more(h, e)
                      }}
                    >
                      <Ellipsis />
                    </button>
                  </div>
                  <div className="gauges" title={offline}>
                    <MemoLiveCard
                      host={h}
                      protocol={displayProtocol}
                      stat={m}
                      verified={verified}
                      act={act}
                      poll={live}
                      offline={offline}
                      edit={missing ? edit : undefined}
                      fileSpace={fileSpace}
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
          host={inspector}
          act={act}
          edit={edit}
          catalog={catalog}
          poll={poll || dedicated.has(inspector.id)}
          stat={dedicated.get(inspector.id) ?? metrics[inspector.id]}
          fileSpace={fileSpaces[fileSpaceKey(inspector.id, inspector.protocol ?? "ssh")]}
          region={inspector.region ?? regions[inspector.id]}
          close={() => select([])}
        />
      )}
    </div>
  )
}
