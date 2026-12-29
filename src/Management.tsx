import { useEffect, useState } from "react"
import {
  ArrowLeftRight,
  CodeXml,
  Copy,
  CopyPlus,
  Ellipsis,
  EyeOff,
  KeyRound,
  LockKeyhole,
  Pencil,
  Pin,
  Play,
  Search,
  Server,
  Square,
  Trash2,
  TriangleAlert,
  UserRound,
  type LucideIcon,
} from "lucide-react"
import { language, t } from "./api"
import { IdentityForm, kinds, Modal } from "./Editor"
import { copyablePublicKey } from "./EditorCredentials"
import { SnippetIcon } from "./SnippetIcon"
import { displayAddress, displayName, setPreference, usePreferences } from "./preferences"
import {
  byName,
  pinStatus,
  sortByName,
  useCopy,
  useHostSelection,
  useMenu,
  type MenuAction,
  type HostSelection,
} from "./ManagementControls"
import { hostPort, relativeTime, ruleForCommand } from "./managementModel"
import {
  bytes,
  countryFlag,
  pct,
  type Catalog,
  type Forward,
  type Host,
  type Identity,
  type Item,
  type Kind,
  type Metric,
  type Snippet,
} from "./model"

export const icons = { host: Server, identity: KeyRound, snippet: CodeXml, forward: ArrowLeftRight }
export const labels = {
  host: "Servers",
  identity: "Identities",
  snippet: "Snippets",
  forward: "Port Forward",
}

export function Empty({
  kind,
  filtered,
  create,
  home = false,
}: {
  kind: Kind
  filtered: boolean
  create: () => void
  home?: boolean
}) {
  const Icon = filtered ? Search : icons[kind]
  const titles = {
    host: home ? "Save a server to reach it in one click" : "No servers yet",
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
          {home && (
            <span>
              {t(
                "Its live load, CPU, memory, disk and traffic show here, and it opens a terminal or files in one click.",
              )}
            </span>
          )}
          {kind === "identity" && <span>{t("Save SSH keys and passwords to use on multiple servers.")}</span>}
          <button className="primary" onClick={create}>
            {t("New " + kinds[kind])}
          </button>
        </>
      )}
    </div>
  )
}

interface ManageProps extends HostSelection {
  kind: Kind
  list: Item[]
  catalog: Catalog
  metrics: Record<string, Metric>
  newItem: () => void
  change: (item: Item) => void
  remove: (item: Item) => void
  duplicate: (item: Item) => void
  done: (catalog: Catalog) => void
  run: (snippet: Snippet) => void
  toggle: (rule: Forward) => void
  active: Record<string, string>
  boundPorts?: Record<string, number>
  forwardErrors?: Record<string, string>
  filtered: boolean
}

function editActions(props: ManageProps, item: Item, copy: MenuAction, locked = false): MenuAction[] {
  const reason = locked ? t("Stop forwarding before editing or deleting this rule.") : undefined
  return [
    { label: t("Edit"), icon: Pencil, disabled: locked, title: reason, run: () => props.change(item) },
    { label: t("Duplicate"), icon: CopyPlus, run: () => props.duplicate(item) },
    copy,
    {
      label: t("Delete"),
      icon: Trash2,
      disabled: locked,
      title: reason,
      danger: true,
      run: () => props.remove(item),
    },
  ]
}

function authName(item: Host | Identity) {
  switch (item.auth) {
    case "pending":
      return t("Set up login")
    case "auto":
      return t("Automatic")
    case "none":
      return t("None")
    case "key":
      return t("SSH key")
    case "password":
      return t("Password")
    case "agent":
      return item.agentSocket === "1password" ? "1Password" : t("SSH agent")
    default:
      return t("Identity")
  }
}

function usage(value?: number) {
  if (value == null) return "var(--tertiary)"
  if (value >= 90) return "var(--danger)"
  if (value >= 75) return "var(--warning)"
}

function rate(value?: number) {
  return value == null ? "—" : bytes(Math.round(value)) + "/s"
}

function ServerList(props: ManageProps) {
  const { act, catalog, metrics, select } = props
  const { redact } = usePreferences()
  const hosts = [...(props.list as Host[])].sort(sortByName)
  const { context, pick, strip, overlay, selection } = useHostSelection(hosts, props)
  const [now, setNow] = useState(Date.now)
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 30000)
    return () => clearInterval(timer)
  }, [])
  const relative = new Intl.RelativeTimeFormat(language, { numeric: "auto" })
  const date = new Intl.DateTimeFormat(language, { dateStyle: "medium", timeStyle: "medium" })
  const identities = new Map(catalog.identities.map((i) => [i.id, i.name]))
  return (
    <>
      <div className="managementHeading">
        <h1>{t("Servers")}</h1>
        {strip}
      </div>
      {redact !== "none" && (
        <div className="managementBanner inline">
          <EyeOff className="accent" />
          <span className="grow">
            {t(redact === "all" ? "Server names and addresses are hidden." : "Server addresses are hidden.")}
          </span>
          <button className="border" onClick={() => setPreference("redact", "none")}>
            {t("Show Details")}
          </button>
        </div>
      )}
      {hosts.length === 0 ? (
        <Empty kind="host" filtered={props.filtered} create={props.newItem} />
      ) : (
        <div
          className="managementTable card"
          onClick={(e) => {
            if (e.target === e.currentTarget) select([])
          }}
        >
          <table className="managementServers" aria-label={t("Servers")}>
            <thead>
              <tr>
                <th>{t("Name")}</th>
                <th className="serverAddress">{t("Address")}</th>
                <th className="serverIdentity">{t("Identity")}</th>
                <th className="serverCPU">CPU</th>
                <th className="serverMem">{t("Mem")}</th>
                <th className="serverDisk">{t("Disk")}</th>
                <th className="serverNetwork">{t("Net ↑ ↓")}</th>
                <th className="serverLast">{t("Last used")}</th>
                <th className="serverTools" aria-label={t("Actions")} />
              </tr>
            </thead>
            <tbody>
              {hosts.map((h) => {
                const m = metrics[h.id]
                const name = displayName(h, redact)
                const address = displayAddress(h, redact)
                const addressDetail =
                  redact === "none"
                    ? (h.username ? h.username + "@" : "") + hostPort(address, h.port)
                    : address
                const identity = h.auth === "identity" ? identities.get(h.identity) || "—" : authName(h)
                const last = t(relativeTime(h.lastUsed, now, relative))
                const lastFull = h.lastUsed && last !== t("Never") ? date.format(h.lastUsed) : last
                const flag = redact === "none" && countryFlag(h.name)
                const network = "↑ " + rate(m?.up) + "  ↓ " + rate(m?.down)
                const details = [name, t("Identity") + " · " + identity, t("Last used") + " · " + lastFull]
                if (m?.os)
                  details.push(
                    m.os,
                    "CPU " +
                      pct(m.cpu) +
                      " · " +
                      t("Mem") +
                      " " +
                      pct(m.memory) +
                      " · " +
                      t("Disk") +
                      " " +
                      pct(m.disk),
                    network,
                  )
                return (
                  <tr
                    key={h.id}
                    tabIndex={0}
                    aria-selected={selection.has(h.id)}
                    onClick={(e) => pick(h.id, e)}
                    onContextMenu={(e) => context(h, e)}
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
                  >
                    <td title={details.join("\n")}>
                      <div className="managementName">
                        {flag && <span>{flag}</span>}
                        <span>{name}</span>
                        {h.pinned && (
                          <span className="managementPin" title={pinStatus()}>
                            <Pin />
                          </span>
                        )}
                        {h.group && <span className="managementTag">{h.group}</span>}
                      </div>
                      <small className="serverRecent">
                        {t("Last used")} · {last}
                      </small>
                    </td>
                    <td className="serverAddress" title={addressDetail}>
                      {address}
                    </td>
                    <td className="serverIdentity">{identity}</td>
                    <td className="serverCPU" style={{ color: usage(m?.cpu) }}>
                      {pct(m?.cpu)}
                    </td>
                    <td className="serverMem" style={{ color: usage(m?.memory) }}>
                      {pct(m?.memory)}
                    </td>
                    <td className="serverDisk" style={{ color: usage(m?.disk) }}>
                      {pct(m?.disk)}
                    </td>
                    <td className="serverNetwork">{m?.up == null && m?.down == null ? "—" : network}</td>
                    <td className="serverLast" title={lastFull}>
                      {last}
                    </td>
                    <td className="serverTools">
                      <div className="actions" onClick={(e) => e.stopPropagation()}>
                        <button className="border" onClick={() => act.files(h)}>
                          {t("Files")}
                        </button>
                        <button className="border" onClick={() => act.monitor(h)}>
                          {t("Monitor")}
                        </button>
                        <button className="border" onClick={() => act.open(h)}>
                          {t("Terminal")}
                        </button>
                        <button className="icon" title={t("Actions")} onClick={(e) => context(h, e)}>
                          <Ellipsis />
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
      {overlay}
    </>
  )
}

const identityIcons: Partial<Record<Identity["auth"], LucideIcon>> = {
  password: LockKeyhole,
  agent: UserRound,
}

function IdentityList(props: ManageProps) {
  const { catalog, done, remove, duplicate } = props
  const [chosen, setChosen] = useState("")
  const [dirty, setDirty] = useState(false)
  const [pending, setPending] = useState<string>()
  const menu = useMenu()
  const { copy, notice } = useCopy()
  const groups = new Map<string, Identity[]>()
  const list = [...(props.list as Identity[])].sort(
    (a, b) => Number(!a.group) - Number(!b.group) || byName(a.group, b.group) || sortByName(a, b),
  )
  for (const i of list) {
    if (!groups.has(i.group)) groups.set(i.group, [])
    groups.get(i.group)!.push(i)
  }
  const selected = (dirty ? catalog.identities : list).find((i) => i.id === chosen) || list[0]
  // Keep an unsaved form mounted while the search temporarily hides its row.
  useEffect(() => {
    if (selected && selected.id !== chosen) {
      setDirty(false)
      setChosen(selected.id)
    }
  }, [selected?.id, chosen])

  if (!selected) return <Empty kind="identity" create={props.newItem} filtered={props.filtered} />
  const target = catalog.identities.find((i) => i.id === menu.id)
  const publicKey = target?.publicKey?.trim()
  const entries: MenuAction[] = target
    ? [
        { label: t("Duplicate"), icon: CopyPlus, run: () => duplicate(target) },
        {
          label: t("Copy Public Key"),
          icon: Copy,
          disabled: !copyablePublicKey(publicKey),
          run: () => {
            if (publicKey && copyablePublicKey(publicKey)) void copy(publicKey)
          },
        },
        { label: t("Delete"), icon: Trash2, danger: true, run: () => remove(target) },
      ]
    : []
  return (
    <>
      <div className="managementIdentities">
        <div className="managementIdentityList card">
          {!list.length && <p className="muted">{t("No matches")}</p>}
          {[...groups].map(([group, items]) => (
            <section key={group}>
              {(group || groups.size > 1) && <h2>{group || t("No Group")}</h2>}
              {items.map((i) => {
                const Icon = identityIcons[i.auth] ?? KeyRound
                return (
                  <button
                    key={i.id}
                    aria-pressed={selected.id === i.id}
                    onClick={() => {
                      if (selected.id === i.id) return
                      if (dirty) setPending(i.id)
                      else setChosen(i.id)
                    }}
                    onContextMenu={(e) => menu.show(e, i.id)}
                  >
                    <span className="managementTile">
                      <Icon />
                    </span>
                    <span className="grow">
                      <span>{i.name}</span>
                      <small>{[authName(i), i.comment].filter(Boolean).join(" · ")}</small>
                    </span>
                    {i.automatic && <span className="managementTag">{t("Automatic")}</span>}
                  </button>
                )
              })}
            </section>
          ))}
        </div>
        <div className="managementIdentityDetail card">
          <IdentityForm
            key={selected.id}
            identity={selected}
            catalog={catalog}
            done={done}
            onDirty={setDirty}
            tools={
              <button
                type="button"
                className="icon"
                aria-haspopup="menu"
                title={t("Actions")}
                onClick={(e) => menu.show(e, selected.id)}
              >
                <Ellipsis />
              </button>
            }
          />
        </div>
      </div>
      {menu.render(entries)}
      {notice}
      {pending && (
        <Modal title={t("Discard unsaved changes?")} close={() => setPending(undefined)}>
          <p className="message">{t("Changes to this identity have not been saved.")}</p>
          <footer>
            <button className="border" onClick={() => setPending(undefined)}>
              {t("Cancel")}
            </button>
            <button
              className="primary destructive"
              onClick={() => {
                setDirty(false)
                setChosen(pending)
                setPending(undefined)
              }}
            >
              {t("Discard")}
            </button>
          </footer>
        </Modal>
      )}
    </>
  )
}

function SnippetList(props: ManageProps) {
  const { change, run } = props
  const menu = useMenu()
  const { copy, notice } = useCopy()
  const list = [...(props.list as Snippet[])].sort(sortByName)
  const target = list.find((s) => s.id === menu.id)
  const entries: MenuAction[] = target
    ? [
        { label: t("Run"), icon: Play, disabled: !target.code.trim(), run: () => run(target) },
        ...editActions(props, target, {
          label: t("Copy Command"),
          icon: Copy,
          run: () => void copy(target.code),
        }),
      ]
    : []
  return (
    <>
      <div className="managementSnippets">
        {list.map((snippet) => (
          <article
            key={snippet.id}
            className="managementSnippet card"
            onContextMenu={(e) => menu.show(e, snippet.id)}
            onDoubleClick={(e) => {
              if (!(e.target as Element).closest("button,pre")) change(snippet)
            }}
          >
            <div className="inline">
              <span className="managementTile">
                <SnippetIcon symbol={snippet.symbol} />
              </span>
              <div className="grow">
                <strong>{snippet.name || t("Untitled")}</strong>
                {snippet.comment && <small>{snippet.comment}</small>}
              </div>
              {snippet.group && <span className="managementTag">{snippet.group}</span>}
            </div>
            <div className="managementPreview">
              <pre tabIndex={0}>{snippet.code.trim()}</pre>
            </div>
            <div className="actions">
              <button className="icon" title={t("Copy Command")} onClick={() => void copy(snippet.code)}>
                <Copy />
              </button>
              <button
                className="icon"
                title={t("Actions")}
                aria-haspopup="menu"
                onClick={(e) => menu.show(e, snippet.id)}
              >
                <Ellipsis />
              </button>
              <span className="grow" />
              <button onClick={() => change(snippet)}>{t("Edit")}</button>
              <button className="border" disabled={!snippet.code.trim()} onClick={() => run(snippet)}>
                <Play />
                {t("Run…")}
              </button>
            </div>
          </article>
        ))}
      </div>
      {menu.render(entries)}
      {notice}
    </>
  )
}

function ForwardList(props: ManageProps) {
  const { active, toggle, boundPorts, catalog, forwardErrors } = props
  const [selected, setSelected] = useState("")
  const { redact } = usePreferences()
  const { copySSH, notice } = useCopy()
  const menu = useMenu()
  const list = props.list as Forward[]
  const hosts = new Map(catalog.hosts.map((h) => [h.id, h]))
  const target = list.find((r) => r.id === menu.id)
  const host = target && hosts.get(target.host)
  const command = target && ruleForCommand(target, boundPorts?.[target.id])
  const running = !!target && !!active[target.id]
  const entries: MenuAction[] = target
    ? [
        {
          label: t(running ? "Stop" : "Start"),
          icon: running ? Square : Play,
          disabled: !running && !host,
          run: () => toggle(target),
        },
        ...editActions(
          props,
          target,
          {
            label: t("Copy SSH Command"),
            icon: Copy,
            disabled: !host || !command,
            title: !command ? t("Start this forward to assign a local port first.") : undefined,
            run: () => {
              if (host && command) void copySSH([host], command)
            },
          },
          running,
        ),
      ]
    : []
  return (
    <>
      <div className="managementTable card">
        <table className="managementForwards" aria-label={t("Port Forward")}>
          <thead>
            <tr>
              <th>{t("Direction")}</th>
              <th>{t("Bind")}</th>
              <th>{t("Through")}</th>
              <th>{t("Target")}</th>
              <th>{t("Status")}</th>
              <th aria-label={t("Actions")} />
            </tr>
          </thead>
          <tbody>
            {list.map((rule) => {
              const h = hosts.get(rule.host)
              const state = active[rule.id]
              const port = rule.listen || boundPorts?.[rule.id]
              const established = state === "Running" || state === "running" || state === "Active"
              const issue = forwardErrors?.[rule.id]
              const error = issue && (redact === "none" ? t(issue) : t("Forwarding failed."))
              const status = !state ? t(error ? "Failed" : "Off") : established ? t("Active") : t(state)
              const label = t(rule.remote ? "Remote" : "Local")
              const destination = redact === "none" ? hostPort(rule.destination, rule.port) : "••••••"
              return (
                <tr
                  key={rule.id}
                  tabIndex={0}
                  aria-selected={selected === rule.id}
                  onFocus={() => setSelected(rule.id)}
                  onClick={() => setSelected(rule.id)}
                  onContextMenu={(e) => {
                    setSelected(rule.id)
                    menu.show(e, rule.id)
                  }}
                  onDoubleClick={(e) => {
                    if (!state && !(e.target as Element).closest("button,input")) props.change(rule)
                  }}
                  onKeyDown={(e) => {
                    if (state || e.target !== e.currentTarget) return
                    if (e.key === "Enter") props.change(rule)
                    if (
                      (e.key === "Delete" || e.key === "Backspace") &&
                      (e.ctrlKey || e.metaKey || e.key === "Delete")
                    ) {
                      e.preventDefault()
                      props.remove(rule)
                    }
                  }}
                >
                  <td>
                    <div className="managementName">
                      <span className="managementTag">{label}</span>
                      {redact === "none" && rule.name && <span>{rule.name}</span>}
                    </div>
                  </td>
                  <td>{port ? ":" + port : t("Automatic")}</td>
                  <td>{h ? displayName(h, redact) : "—"}</td>
                  <td>{destination}</td>
                  <td>
                    <span className="managementForwardStatus" title={error}>
                      <i
                        className={"dot " + (established ? "good" : state ? "pending" : error ? "bad" : "")}
                      />
                      {status}
                      {error && <TriangleAlert className="danger" aria-label={error} />}
                    </span>
                  </td>
                  <td>
                    <div className="actions">
                      <button
                        className="icon"
                        title={t("Actions")}
                        aria-haspopup="menu"
                        onClick={(e) => menu.show(e, rule.id)}
                      >
                        <Ellipsis />
                      </button>
                      <button
                        className="managementToggle"
                        role="switch"
                        aria-checked={!!state}
                        title={t(state ? "Stop" : "Start")}
                        aria-label={
                          t(state ? "Stop" : "Start") + " · " + label + " · " + (port || t("Automatic"))
                        }
                        disabled={(!state && !h) || state === "Stopping…" || state === "stopping"}
                        onClick={() => toggle(rule)}
                      />
                    </div>
                  </td>
                </tr>
              )
            })}
          </tbody>
        </table>
      </div>
      {menu.render(entries)}
      {notice}
    </>
  )
}

export function Manage(props: ManageProps) {
  const { kind, list, filtered, newItem } = props
  return (
    <div className={"page management management-" + kind}>
      {kind !== "host" && <h1>{t(labels[kind])}</h1>}
      {kind === "host" ? (
        <ServerList {...props} />
      ) : kind === "identity" ? (
        <IdentityList {...props} />
      ) : !list.length ? (
        <Empty kind={kind} filtered={filtered} create={newItem} />
      ) : kind === "snippet" ? (
        <SnippetList {...props} />
      ) : (
        <ForwardList {...props} />
      )}
    </div>
  )
}
