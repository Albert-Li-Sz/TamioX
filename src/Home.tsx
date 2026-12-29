import { Activity } from "./Agent"
import { useEffect, useState, useLayoutEffect, useRef } from "react"
import {
  Ellipsis,
  Folder,
  Terminal,
  X,
  Server,
  KeyRound,
  CodeXml,
  ArrowLeftRight,
  Search,
  Play,
  Square,
  Pencil,
  Trash2,
  Copy,
  ShieldCheck,
} from "lucide-react"
import { call, stream, t } from "./api"
import {
  countryFlag,
  osLogo,
  bytes,
  metric,
  pct,
  endpoint,
  type Catalog,
  type Host,
  type Item,
  type Kind,
  type Metric,
  type Snippet,
  type Forward,
} from "./model"
import { kinds } from "./Editor"

export const icons = { host: Server, identity: KeyRound, snippet: CodeXml, forward: ArrowLeftRight }
export const labels = {
  host: "Servers",
  identity: "Identities",
  snippet: "Snippets",
  forward: "Port Forward",
}
export function useMetrics(catalog: Catalog, poll: boolean) {
  const [data, setData] = useState<Record<string, Metric>>({})
  useEffect(() => {
    setData({})
    if (!poll) return
    const clean = catalog.hosts
      .filter((h) => h.auth !== "pending" && catalog.known[endpoint(h)])
      .map((h) => {
        let disposed = false
        let timer: number, cancel: () => void
        function watch() {
          cancel = stream("watch", crypto.randomUUID(), { host: h.id }, (e) => {
            if (disposed) return
            if (e.type === "status") setData((old) => ({ ...old, [h.id]: metric(e.value, old[h.id]) }))
            if (e.type === "end") {
              setData((old) => ({ ...old, [h.id]: { error: e.value || t("Session closed") } }))
              timer = window.setTimeout(watch, 30000)
            }
          })
        }
        watch()
        return () => {
          disposed = true
          clearTimeout(timer)
          cancel()
        }
      })
    return () => clean.forEach((dispose) => dispose())
  }, [catalog, poll])
  return data
}
function SystemBadge({ metric: m }: { metric: Metric }) {
  const ref = useRef<HTMLSpanElement>(null)
  const text = m.os + (m.uptime ? ` · ${t("Uptime")} ${Math.floor(m.uptime / 3600)}h` : "")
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
export function Ring({ value, title, cache = 0 }: { value?: number; title: string; cache?: number }) {
  const n = Math.min(100, Math.max(0, value ?? 0))
  return (
    <div className="gauge">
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
function Overview({ m }: { m: Metric }) {
  return (
    <>
      <div className="box">
        <div className="inline">
          <strong>{m.os}</strong>
          <span className="grow" />
          {t("Uptime")} {Math.floor((m.uptime ?? 0) / 3600)}h
        </div>
        <div className="inline">
          <b className="big">{pct(m.cpu)}</b>CPU · {m.cores} {t("Cores")} · {t("Load")} {m.load}
        </div>
        <div className="bars">
          {Array.from({ length: 32 }, (_, i) => (
            <i className={(i * 100) / 32 < (m.cpu ?? 0) ? "on" : ""} key={i} />
          ))}
        </div>
      </div>
      {[
        ["Memory", m.memory, m.ram],
        ["Disk", m.disk, m.capacity],
      ].map(([k, n, total]) => (
        <div className="box" key={k}>
          <strong>{t(String(k))}</strong>
          <div className="inline">
            <b className="big">{pct(n as number)}</b>
            {bytes((Number(total) * 1024 * Number(n)) / 100)} / {bytes(Number(total) * 1024)}
          </div>
          <progress value={Number(n) || 0} max="100" />
        </div>
      ))}
      <div className="box">
        <strong>{t("Network")}</strong>
        <p>
          ↓ {bytes(m.down)}/s　 ↑ {bytes(m.up)}/s
        </p>
      </div>
    </>
  )
}
type Actions = {
  open: (h: Host) => void
  files: (h: Host) => void
  more: (h: Host) => void
  enable: (h: Host, act: () => void) => void
}
function Inspector({
  host,
  m,
  close,
  act,
  verified,
  poll,
}: {
  host: Host
  m?: Metric
  close: () => void
  act: Actions
  verified: boolean
  poll: boolean
}) {
  const [tab, setTab] = useState("Overview"),
    [text, setText] = useState("")
  useEffect(() => {
    setText("")
    if (tab === "Overview" || tab === "Activity" || !verified) return
    let cancelled = false,
      timer: number
    const read = () =>
      call<string>("inspect", { host: host.id, view: tab.toLowerCase() })
        .then((v) => {
          if (!cancelled) {
            setText(v || t("No results"))
            timer = window.setTimeout(read, 10000)
          }
        })
        .catch((e) => {
          if (!cancelled) setText(String(e))
        })
    void read()
    return () => {
      cancelled = true
      clearTimeout(timer)
    }
  }, [host.id, tab, verified])
  return (
    <aside className="inspector">
      <div className="inline">
        <strong>{host.name}</strong>
        <span className="grow" />
        <button className="icon" title={t("Close")} onClick={close}>
          <X />
        </button>
      </div>
      <div className="segments">
        {["Overview", "Processes", "Containers", "Activity"].map((v) => (
          <button className={v === tab ? "active" : ""} key={v} onClick={() => setTab(v)}>
            {t(v)}
          </button>
        ))}
      </div>
      <div className="inspectBody">
        {tab === "Activity" ? (
          <Activity host={host.id} />
        ) : !verified ? (
          <button className="border" onClick={() => act.enable(host, () => {})}>
            <ShieldCheck />
            {t(host.auth === "pending" ? "Set up login" : "Verify host key")}
          </button>
        ) : tab !== "Overview" ? (
          <pre>{text || t("Loading…")}</pre>
        ) : m?.os ? (
          <Overview m={m} />
        ) : (
          <p>{m?.error ?? (poll ? t("Connecting…") : t("Monitoring paused"))}</p>
        )}
      </div>
      <div className="inline">
        <button className="border" onClick={() => act.files(host)}>
          <Folder />
          {t("Files")}
        </button>
        <button className="primary" onClick={() => act.open(host)}>
          <Terminal />
          {t("Terminal")}
        </button>
      </div>
    </aside>
  )
}
export function Empty({ kind, filtered, create }: { kind: Kind; filtered: boolean; create: () => void }) {
  const Icon = filtered ? Search : icons[kind]
  const titles = {
    host: "Save a server to reach it in one click",
    identity: "No identities yet",
    snippet: "No snippets yet",
    forward: "No port forwards yet",
  }
  return (
    <div className="empty card">
      <Icon size={32} strokeWidth={1.4} />
      <strong>{filtered ? t("No matches") : t(titles[kind])}</strong>
      {!filtered && (
        <>
          {kind === "host" && (
            <span>
              {t(
                "Its live load, CPU, memory, disk and traffic show here, and it opens a terminal or files in one click.",
              )}
            </span>
          )}
          <button className="primary" onClick={create}>
            {t("New " + kinds[kind])}
          </button>
        </>
      )}
    </div>
  )
}
export function Home({
  hosts,
  catalog,
  metrics,
  act,
  create,
  poll,
  select,
  selected,
}: {
  hosts: Host[]
  catalog: Catalog
  metrics: Record<string, Metric>
  act: Actions
  create: () => void
  poll: boolean
  select: (ids: string[]) => void
  selected: string[]
}) {
  const anchor = useRef("")
  const inspector = selected.length === 1 ? hosts.find((h) => h.id === selected[0]) : undefined
  function pick(id: string, event: React.MouseEvent) {
    event.stopPropagation()
    if (event.metaKey || event.ctrlKey) {
      anchor.current = id
      select(selected.includes(id) ? selected.filter((v) => v !== id) : [...selected, id])
    } else if (event.shiftKey && selected.length) {
      const ids = hosts.map((h) => h.id)
      const start = ids.indexOf(anchor.current || selected[0]),
        end = ids.indexOf(id)
      select(start < 0 ? [id] : ids.slice(Math.min(start, end), Math.max(start, end) + 1))
    } else {
      anchor.current = id
      select([id])
    }
  }
  return (
    <div className="home">
      <div className="gridScroll" onClick={() => select([])}>
        {hosts.length === 0 ? (
          <Empty kind="host" create={create} filtered={catalog.hosts.length > 0} />
        ) : (
          <div className="cards">
            {hosts.map((h) => {
              const flag = countryFlag(h.name),
                m = metrics[h.id],
                verified = h.auth !== "pending" && !!catalog.known[endpoint(h)]
              return (
                <article
                  key={h.id}
                  tabIndex={0}
                  className={"card server " + (selected.includes(h.id) ? "highlight" : "")}
                  onClick={(e) => pick(h.id, e)}
                  onDoubleClick={(e) => {
                    if (!(e.target as Element).closest("button")) act.open(h)
                  }}
                  onKeyDown={(e) => {
                    if (e.target === e.currentTarget && e.key === "Enter") act.open(h)
                  }}
                  onContextMenu={(e) => {
                    e.preventDefault()
                    act.more(h)
                  }}
                >
                  <div className="cardHead">
                    <i
                      className={
                        "dot " + (m?.os ? "good" : m?.error ? "bad" : verified && poll ? "pending" : "")
                      }
                    />
                    {flag && <span className="flag">{flag}</span>}
                    <strong>{h.name.toUpperCase()}</strong>
                    {m?.os && <SystemBadge metric={m} />}
                    <span className="grow" />
                    <button
                      className="icon"
                      title={t("Terminal")}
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
                    {!verified ? (
                      <button
                        className="soft"
                        onClick={(e) => {
                          e.stopPropagation()
                          act.enable(h, () => {})
                        }}
                      >
                        <ShieldCheck />
                        {t(h.auth === "pending" ? "Set up login" : "Verify host key")}
                      </button>
                    ) : m?.os ? (
                      <>
                        <Ring value={m.cpu} title="CPU" />
                        <Ring value={m.memory} cache={m.cache} title="MEM" />
                        <Ring value={m.disk} title="DISK" />
                      </>
                    ) : (
                      <small>{m?.error ?? (poll ? t("Connecting…") : t("Monitoring paused"))}</small>
                    )}
                  </div>
                </article>
              )
            })}
          </div>
        )}
      </div>
      {inspector && (
        <Inspector
          key={inspector.id}
          host={inspector}
          m={metrics[inspector.id]}
          act={act}
          verified={inspector.auth !== "pending" && !!catalog.known[endpoint(inspector)]}
          poll={poll}
          close={() => select([])}
        />
      )}
    </div>
  )
}
interface ManageProps {
  kind: Kind
  list: Item[]
  catalog: Catalog
  metrics: Record<string, Metric>
  act: Actions
  newItem: () => void
  change: (item: Item) => void
  remove: (item: Item) => void
  run: (snippet: Snippet) => void
  toggle: (rule: Forward) => void
  active: Record<string, string>
  filtered: boolean
}
export function Manage({
  kind,
  list,
  catalog,
  metrics,
  act,
  change,
  remove,
  newItem,
  filtered,
  run,
  toggle,
  active,
}: ManageProps) {
  return (
    <div className="page">
      <h1>{t(labels[kind])}</h1>
      {!list.length ? (
        <Empty kind={kind} filtered={filtered} create={newItem} />
      ) : (
        <div className="card tableWrap">
          <table>
            <thead>
              <tr>
                <th>{t("Name")}</th>
                {(kind === "host"
                  ? ["Address", "Identity", "CPU", "Mem", "Disk"]
                  : kind === "snippet"
                    ? ["Command"]
                    : kind === "identity"
                      ? ["Type"]
                      : ["Server", "Direction", "Destination"]
                ).map((s) => (
                  <th key={s}>{t(s)}</th>
                ))}
                <th />
              </tr>
            </thead>
            <tbody>
              {list.map((item) => {
                const m = metrics[item.id]
                return (
                  <tr key={item.id} onDoubleClick={() => ("address" in item ? act.open(item) : change(item))}>
                    <td>
                      <strong>
                        {"address" in item && countryFlag(item.name)} {item.name}
                      </strong>
                      {"group" in item && item.group && <small className="sub">{item.group}</small>}
                    </td>
                    {"address" in item ? (
                      <>
                        <td>
                          {item.username}@{item.address} · {item.port}
                        </td>
                        <td>
                          {item.auth === "identity"
                            ? catalog.identities.find((i) => i.id === item.identity)?.name
                            : t(item.auth === "pending" ? "Set up login" : item.auth)}
                        </td>
                        <td>{pct(m?.cpu)}</td>
                        <td>{pct(m?.memory)}</td>
                        <td>{pct(m?.disk)}</td>
                      </>
                    ) : "code" in item ? (
                      <td>
                        <code>{item.code}</code>
                      </td>
                    ) : "host" in item ? (
                      <>
                        <td>{catalog.hosts.find((h) => h.id === item.host)?.name}</td>
                        <td>
                          {t(item.remote ? "Remote" : "Local")} · {item.listen}
                        </td>
                        <td>
                          {item.destination}:{item.port}
                          <small className="sub">{t(active[item.id] || "")}</small>
                        </td>
                      </>
                    ) : (
                      <td>{t(item.auth === "password" ? "Password" : "SSH key")}</td>
                    )}
                    <td>
                      <div className="actions" onDoubleClick={(e) => e.stopPropagation()}>
                        {"address" in item && (
                          <>
                            <button className="icon" title={t("Terminal")} onClick={() => act.open(item)}>
                              <Terminal />
                            </button>
                            <button className="icon" title={t("Files")} onClick={() => act.files(item)}>
                              <Folder />
                            </button>
                          </>
                        )}
                        {"code" in item && (
                          <>
                            <button
                              title={t("Copy")}
                              className="icon"
                              onClick={() => void navigator.clipboard.writeText(item.code)}
                            >
                              <Copy />
                            </button>
                            <button className="icon" title={t("Run")} onClick={() => run(item)}>
                              <Play />
                            </button>
                          </>
                        )}
                        {"host" in item && (
                          <button
                            className="icon"
                            title={t(active[item.id] ? "Stop" : "Start")}
                            onClick={() => toggle(item)}
                          >
                            {active[item.id] ? <Square /> : <Play />}
                          </button>
                        )}
                        <button
                          className="icon"
                          title={t("Edit")}
                          disabled={!!active[item.id]}
                          onClick={() => change(item)}
                        >
                          <Pencil />
                        </button>
                        <button
                          className="icon danger"
                          title={t("Delete")}
                          disabled={!!active[item.id]}
                          onClick={() => remove(item)}
                        >
                          <Trash2 />
                        </button>
                      </div>
                    </td>
                  </tr>
                )
              })}
            </tbody>
          </table>
        </div>
      )}
    </div>
  )
}
