import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react"
import {
  ArrowLeftRight,
  ArrowRight,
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
  Trash2,
  TriangleAlert,
  UserRound,
  type LucideIcon,
} from "lucide-react"
import { language, t } from "./api"
import { Modal } from "./EditorFrame"
import { copyablePublicKey } from "./EditorCredentials"
import { IdentityForm, type IdentitySelection } from "./EditorIdentity"
import { identityName, identitySource, nextIdentityIndex } from "./identityModel"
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
import { hostPort, relativeTime, rowTarget, ruleForCommand, serverColumns, serverRate } from "./managementModel"
import { forwardLabel } from "./forwardModel"
import {
  countryFlag,
  enabledProtocols,
  kinds,
  pct,
  protocolNames,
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
  const Icon = filtered ? Search : kind === "identity" ? UserRound : kind === "forward" ? ArrowRight : icons[kind]
  const titles = {
    host: home ? "Save a server to reach it in one click" : "No servers yet",
    identity: "No identities yet",
    snippet: "No snippets yet",
    forward: "No port forwards",
  }
  return (
    <div className={"empty card" + (kind === "host" && filtered ? " noMatchingServers" : "")}>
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
          {kind === "identity" && <span>{t("Use SSH keys and passwords on any server, as any user.")}</span>}
          <button className="primary" onClick={create}>
            {kind === "identity" ? t("New Key") : t("New " + kinds[kind])}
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
  newIdentityId?: string
  run: (snippet: Snippet) => void
  toggle: (rule: Forward) => void
  active: Record<string, string>
  boundPorts?: Record<string, number>
  forwardErrors?: Record<string, string>
  filtered: boolean
}

function editActions(props: ManageProps, item: Item, copy: MenuAction | MenuAction[], locked = false): MenuAction[] {
  const reason = locked ? t("Stop forwarding before editing this rule.") : undefined
  return [
    { label: t("Edit"), icon: Pencil, disabled: locked, title: reason, run: () => props.change(item) },
    { label: t("Duplicate"), icon: CopyPlus, run: () => props.duplicate(item) },
    ...(Array.isArray(copy) ? copy : [copy]),
    {
      label: t("Delete"),
      icon: Trash2,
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

function HiddenDetail({ label, length }: { label: string; length: number }) {
  return (
    <span
      role="img"
      aria-label={label}
      className="serverMask"
      style={{ width: Math.max(4, Math.min(length, 36)) + "ch" }}
    />
  )
}

function ServerAddress({ address }: { address: string }) {
  if (address.length <= 16) return <>{address}</>
  const characters = Array.from(address)
  // Keep the domain suffix or final IPv6 segments readable when the middle is clipped.
  return (
    <span className="serverEndpoint">
      <span>{characters.slice(0, -8).join("")}</span>
      <span>{characters.slice(-8).join("")}</span>
    </span>
  )
}

function ServerList(props: ManageProps) {
  const { act, catalog, metrics, select } = props
  const { redact } = usePreferences()
  const hosts = useMemo(() => [...(props.list as Host[])].sort(sortByName), [props.list])
  const { context, pick, strip, overlay, selection } = useHostSelection(hosts, props)
  const table = useRef<HTMLDivElement>(null)
  const [width, setWidth] = useState(0)
  const hasHosts = hosts.length > 0
  useLayoutEffect(() => {
    if (!table.current) return
    const observer = new ResizeObserver(([entry]) => setWidth(entry.contentRect.width))
    observer.observe(table.current)
    return () => observer.disconnect()
  }, [hasHosts])
  const columns = serverColumns(width)
  const order = useMemo(() => hosts.map((host) => host.id), [hosts])
  const [focused, setFocused] = useState("")
  const tabStop = selection.has(focused) && order.includes(focused)
    ? focused
    : order.find((id) => selection.has(id)) ?? order[0]
  const [now, setNow] = useState(Date.now)
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 30000)
    return () => clearInterval(timer)
  }, [])
  const relative = useMemo(() => new Intl.RelativeTimeFormat(language, { numeric: "auto" }), [language])
  const date = useMemo(
    () => new Intl.DateTimeFormat(language, { dateStyle: "medium", timeStyle: "medium" }),
    [language],
  )
  const identities = useMemo(
    () => new Map(catalog.identities.map((i) => [i.id, identityName(i, t)])),
    [catalog.identities, language],
  )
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
          ref={table}
          className="managementTable card"
          onClick={(e) => {
            if (e.target === e.currentTarget) select([])
          }}
        >
          <table className="managementServers" role="grid" aria-multiselectable="true" aria-label={t("Servers")}>
            <thead>
              <tr>
                <th>{t("Name")}</th>
                <th className="serverAddress">{t("Address")}</th>
                <th className="serverIdentity" hidden={!columns.identity}>{t("Identity")}</th>
                <th className="serverCPU" hidden={!columns.cpu}>CPU</th>
                <th className="serverMem" hidden={!columns.memory}>{t("Mem")}</th>
                <th className="serverDisk" hidden={!columns.disk}>{t("Disk")}</th>
                <th className="serverNetwork" hidden={!columns.network}>{t("Net ↑ ↓")}</th>
                <th className="serverLast" hidden={!columns.last}>{t("Last used")}</th>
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
                const flag = redact === "none" && countryFlag(h.region ?? "")
                const network = "↑ " + serverRate(m?.up) + "  ↓ " + serverRate(m?.down)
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
                    tabIndex={h.id === tabStop ? 0 : -1}
                    aria-selected={selection.has(h.id)}
                    aria-haspopup="menu"
                    onFocus={() => setFocused(h.id)}
                    onClick={(e) => {
                      e.currentTarget.focus({ preventScroll: true })
                      pick(h.id, e)
                    }}
                    onContextMenu={(e) => context(h, e)}
                    onDoubleClick={(e) => {
                      if (!(e.target as Element).closest("button")) act.open(h)
                    }}
                    onKeyDown={(e) => {
                      if (e.target !== e.currentTarget || e.nativeEvent.isComposing) return
                      const target = rowTarget(order, h.id, e.key)
                      if (target) {
                        e.preventDefault()
                        pick(target, e, h.id)
                        const row = e.currentTarget.closest("tbody")?.rows[order.indexOf(target)]
                        row?.focus({ preventScroll: true })
                        row?.scrollIntoView({ block: "nearest", inline: "nearest" })
                      } else if (e.key === "ContextMenu" || (e.shiftKey && e.key === "F10")) {
                        context(h, e)
                      } else if (e.key === "Enter") {
                        e.preventDefault()
                        act.open(h)
                      } else if (e.key === " ") {
                        e.preventDefault()
                        pick(h.id, e)
                      }
                    }}
                  >
                    <td title={details.join("\n")}>
                      <div className="managementName">
                        {flag && <span>{flag}</span>}
                        {redact === "all" || (redact !== "none" && name !== h.name)
                          ? <HiddenDetail label={name} length={h.name.length} />
                          : <span className="serverLabel">{name}</span>}
                        {h.pinned && (
                          <span className="managementPin" title={pinStatus()}>
                            <Pin />
                          </span>
                        )}
                        {h.group && <span className="managementTag" title={h.group}>{h.group}</span>}
                      </div>
                      <small
                        className="managementCapabilities"
                        title={t("Enabled connections") + " · " + enabledProtocols(h).map((value) => t(protocolNames[value])).join(" · ")}
                      >
                        {enabledProtocols(h).map((value) => t(protocolNames[value])).join(" · ")}
                      </small>
                    </td>
                    <td className="serverAddress" title={addressDetail} aria-label={address}>
                      {redact === "none"
                        ? <ServerAddress address={address} />
                        : <HiddenDetail label={address} length={h.address.length} />}
                    </td>
                    <td className="serverIdentity" hidden={!columns.identity} title={identity}>{identity}</td>
                    <td className="serverCPU" hidden={!columns.cpu} style={{ color: usage(m?.cpu) }}>
                      {pct(m?.cpu)}
                    </td>
                    <td className="serverMem" hidden={!columns.memory} style={{ color: usage(m?.memory) }}>
                      {pct(m?.memory)}
                    </td>
                    <td className="serverDisk" hidden={!columns.disk} style={{ color: usage(m?.disk) }}>
                      {pct(m?.disk)}
                    </td>
                    <td className="serverNetwork" hidden={!columns.network} title={network}>
                      {m?.up == null && m?.down == null ? "—" : network}
                    </td>
                    <td className="serverLast" hidden={!columns.last} title={lastFull}>
                      {last}
                    </td>
                    <td className="serverTools">
                      <div className="actions" onClick={(e) => e.stopPropagation()}>
                        <button tabIndex={-1} className="border" onClick={() => act.files(h)}>
                          {t("Files")}
                        </button>
                        <button tabIndex={-1} className="border" onClick={() => act.monitor(h)}>
                          {t("Monitor")}
                        </button>
                        <button tabIndex={-1} className="border" onClick={() => act.open(h)}>
                          {t("Terminal")}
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
  const { catalog, done, remove, duplicate, newIdentityId } = props
  const [chosen, setChosen] = useState("")
  const [pending, setPending] = useState<string>()
  const [detailMenu, setDetailMenu] = useState(false)
  const editor = useRef<IdentitySelection>(null)
  const listRef = useRef<HTMLDivElement>(null)
  const lastCreated = useRef<string>(undefined)
  const menu = useMenu()
  const { copy, notice } = useCopy()
  const groups = new Map<string, Identity[]>()
  const list = [...(props.list as Identity[])].sort(
    (a, b) =>
      Number(!a.group) - Number(!b.group) ||
      byName(a.group, b.group) ||
      byName(identityName(a, t), identityName(b, t)),
  )
  for (const i of list) {
    if (!groups.has(i.group)) groups.set(i.group, [])
    groups.get(i.group)!.push(i)
  }
  const selected = catalog.identities.find((i) => i.id === chosen) || list[0]
  const visibleSelection = list.find((i) => i.id === selected?.id) || list[0]
  async function selectIdentity(id: string) {
    if (selected?.id === id) return
    const result = await editor.current?.beforeSelect()
    if (!result || result === "ready") {
      setChosen(id)
      return
    }
    if (listRef.current?.contains(document.activeElement))
      listRef.current.querySelector<HTMLButtonElement>('button[aria-pressed="true"]')?.focus()
    if (result === "invalid") setPending(id)
  }
  useEffect(() => {
    if (selected && selected.id !== chosen) setChosen(selected.id)
    if (
      newIdentityId &&
      lastCreated.current !== newIdentityId &&
      catalog.identities.some((i) => i.id === newIdentityId)
    ) {
      lastCreated.current = newIdentityId
      void selectIdentity(newIdentityId)
    }
  }, [selected?.id, chosen, newIdentityId, catalog.identities])
  useEffect(() => {
    listRef.current?.querySelector('button[aria-pressed="true"]')?.scrollIntoView({ block: "nearest" })
  }, [selected?.id])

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
        <div
          ref={listRef}
          className="managementIdentityList card"
          role="group"
          aria-label={t("Identities")}
          onKeyDown={(event) => {
            if (event.altKey || event.metaKey || event.ctrlKey || event.nativeEvent.isComposing) return
            const rows = [...event.currentTarget.querySelectorAll("button")]
            const index = rows.indexOf(event.target as HTMLButtonElement)
            const next = nextIdentityIndex(index, rows.length, event.key)
            if (next === undefined) return
            event.preventDefault()
            event.stopPropagation()
            rows[next].focus()
            void selectIdentity(list[next].id)
          }}
        >
          {!list.length && <p className="muted">{t("No matches")}</p>}
          {[...groups].map(([group, items]) => (
            <section key={group}>
              {group && <h2>{group}</h2>}
              {items.map((i) => {
                const Icon = identityIcons[i.auth] ?? KeyRound
                const name = identityName(i, t)
                const detail = [identitySource(i, catalog, t), i.comment].filter(Boolean).join(" · ")
                return (
                  <button
                    key={i.id}
                    title={name + "\n" + detail}
                    aria-pressed={selected.id === i.id}
                    tabIndex={visibleSelection.id === i.id ? 0 : -1}
                    onClick={() => void selectIdentity(i.id)}
                    onContextMenu={(e) => {
                      setDetailMenu(false)
                      menu.show(e, i.id)
                    }}
                  >
                    <span className="managementTile">
                      <Icon />
                    </span>
                    <span className="grow">
                      <span>{name}</span>
                      <small>{detail}</small>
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
            selectionRef={editor}
            tools={
              <button
                type="button"
                className="icon"
                aria-haspopup="menu"
                title={t("Actions")}
                onClick={(e) => {
                  setDetailMenu(true)
                  menu.show(e, selected.id)
                }}
              >
                <Ellipsis />
              </button>
            }
          />
        </div>
      </div>
      {menu.render(detailMenu ? entries.filter((entry) => entry.icon !== Copy) : entries)}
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
  const [invalid, setInvalid] = useState(false)
  const { copy, notice } = useCopy()
  const list = useMemo(() => [...(props.list as Snippet[])].sort(sortByName), [props.list])
  function start(snippet: Snippet) {
    if (!snippet.code.trim() || snippet.code.includes("\0")) setInvalid(true)
    else run(snippet)
  }
  const target = list.find((s) => s.id === menu.id)
  const entries: MenuAction[] = target
    ? [
        { label: t("Run…"), icon: Play, run: () => start(target) },
        ...editActions(props, target, {
          label: t("Copy Command"),
          icon: Copy,
          disabled: !target.code,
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
            tabIndex={-1}
            onContextMenu={(e) => menu.show(e, snippet.id)}
          >
            <div className="inline">
              <span className="managementTile" title={snippet.symbol || "terminal"}>
                <SnippetIcon symbol={snippet.symbol} />
              </span>
              <div className="grow">
                <strong title={snippet.name}>{snippet.name || t("Untitled")}</strong>
                {snippet.comment && <small title={snippet.comment}>{snippet.comment}</small>}
              </div>
              {snippet.group && (
                <span className="managementTag" title={snippet.group}>
                  {snippet.group}
                </span>
              )}
            </div>
            <div className="managementPreview">
              <pre title={snippet.code.trim()}>{snippet.code.trim()}</pre>
            </div>
            <div className="actions">
              <button
                className="icon snippetMore"
                title={t("Actions")}
                aria-label={t("Snippet actions") + " " + snippet.name}
                aria-haspopup="menu"
                onClick={(e) => menu.show(e, snippet.id)}
              >
                <Ellipsis />
              </button>
              <span className="grow" />
              <button onClick={() => change(snippet)}>{t("Edit")}</button>
              <button className="border" onClick={() => start(snippet)}>
                <Play />
                {t("Run…")}
              </button>
            </div>
          </article>
        ))}
      </div>
      {menu.render(entries)}
      {invalid && (
        <Modal title={t("Run")} close={() => setInvalid(false)}>
          <div className="sheetBody" role="alert">
            {t("This snippet has no valid command to run.")}
          </div>
          <footer>
            <button className="primary" onClick={() => setInvalid(false)}>
              {t("Close")}
            </button>
          </footer>
        </Modal>
      )}
      {notice}
    </>
  )
}

function ForwardList(props: ManageProps) {
  const { active, toggle, boundPorts, catalog, forwardErrors } = props
  const selected = props.selected[0] ?? ""
  const setSelected = (id: string) => {
    if (id !== selected) props.select([id])
  }
  const { redact } = usePreferences()
  const { copySSH, notice } = useCopy()
  const menu = useMenu()
  const list = props.list as Forward[]
  const order = list.map((r) => r.id)
  const hosts = new Map(catalog.hosts.map((h) => [h.id, h]))
  const target = list.find((r) => r.id === menu.id)
  const host = target && hosts.get(target.host)
  const command = target?.port ? ruleForCommand(target, boundPorts?.[target.id]) : undefined
  const running = !!target && !!active[target.id]
  const selectedIndex = order.indexOf(selected)
  const picked = list[selectedIndex]
  const { remove } = props
  useEffect(() => {
    if (!picked) return
    function onDelete(e: KeyboardEvent) {
      if (
        e.defaultPrevented ||
        e.isComposing ||
        !(e.metaKey || e.ctrlKey) ||
        e.key !== "Backspace" ||
        document.querySelector("dialog[open],[role=menu]") ||
        (e.target instanceof Element && e.target.closest("input,textarea,select,[contenteditable=true]"))
      )
        return
      e.preventDefault()
      remove(picked)
    }
    window.addEventListener("keydown", onDelete)
    return () => window.removeEventListener("keydown", onDelete)
  }, [picked, remove])
  const copyCommand = (mode: "shell" | "tunnel"): MenuAction => ({
    label: t(mode === "shell" ? "Copy SSH Command" : "Copy Tunnel-Only Command"),
    icon: Copy,
    disabled: !host || !command,
    title: target?.port === 0
      ? t("Set a target port before starting this forward.")
      : !host
        ? t("Assign a server to this rule first.")
        : !command
          ? t("Start this forward to assign a local port first.")
          : undefined,
    run: () => {
      if (host && command) void copySSH([host], command, mode)
    },
  })
  const entries: MenuAction[] = target
    ? editActions(props, target, [copyCommand("shell"), copyCommand("tunnel")], running)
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
            {list.map((rule, index) => {
              const h = hosts.get(rule.host)
              const state = active[rule.id]
              const port = rule.listen || boundPorts?.[rule.id]
              const established = state === "Running" || state === "running" || state === "Active"
              const issue = forwardErrors?.[rule.id]
              const error = issue && (redact === "none" ? t(issue) : t("Forwarding failed."))
              const draft = rule.port === 0
              const status = !state
                ? t(draft ? "Draft" : error ? "Failed" : "Off")
                : established
                  ? t("Active")
                  : t(state)
              const label = t(rule.remote ? "Remote" : "Local")
              const name = redact === "none" ? forwardLabel(rule) : ""
              const through = h ? displayName(h, redact) : t("Unassigned")
              const destination = redact === "none" ? hostPort(rule.destination, rule.port) : "••••••"
              const hint = state
                ? t("Stop")
                : draft
                  ? t("Set a target port before starting this forward.")
                  : h
                    ? t("Start")
                    : t("Assign a server to this rule first.")
              return (
                <tr
                  key={rule.id}
                  tabIndex={index === Math.max(0, selectedIndex) ? 0 : -1}
                  aria-selected={selected === rule.id}
                  aria-haspopup="menu"
                  aria-keyshortcuts="Shift+F10 Delete Meta+Backspace Control+Backspace"
                  onFocus={() => setSelected(rule.id)}
                  onClick={(e) => {
                    if (!(e.target as Element).closest("button,input")) e.currentTarget.focus()
                  }}
                  onContextMenu={(e) => {
                    setSelected(rule.id)
                    menu.show(e, rule.id)
                  }}
                  onDoubleClick={(e) => {
                    if (!state && !(e.target as Element).closest("button,input")) props.change(rule)
                  }}
                  onKeyDown={(e) => {
                    if (e.nativeEvent.isComposing) return
                    const next = rowTarget(order, rule.id, e.key)
                    if (next !== undefined) {
                      e.preventDefault()
                      e.currentTarget.closest("tbody")?.rows[order.indexOf(next)]?.focus()
                    } else if (e.key === "ContextMenu" || (e.shiftKey && e.key === "F10")) {
                      menu.show(e, rule.id)
                    } else if (e.key === "Delete") {
                      e.preventDefault()
                      props.remove(rule)
                    } else if (!state && e.key === "Enter" && e.target === e.currentTarget) {
                      e.preventDefault()
                      props.change(rule)
                    }
                  }}
                >
                  <td title={name || undefined}>
                    <span className={"managementTag" + (rule.remote ? "" : " forwardLocal")}>{label}</span>
                  </td>
                  <td>{port ? ":" + port : t("Automatic")}</td>
                  <td title={through}>{through}</td>
                  <td title={destination}>{destination}</td>
                  <td>
                    <span className="managementForwardStatus" title={error ? status + " · " + error : status}>
                      <i
                        className={"dot " + (established ? "good" : state ? "pending" : error ? "bad" : "")}
                      />
                      <span>{status}</span>
                      {error && <TriangleAlert className="danger" aria-label={error} />}
                    </span>
                  </td>
                  <td>
                    <div className="actions" title={hint}>
                      <button
                        className="managementToggle"
                        role="switch"
                        aria-checked={!!state}
                        title={hint}
                        aria-label={
                          t(state ? "Stop" : "Start") + " · " + label + " · " + (port || t("Automatic"))
                        }
                        disabled={(!state && (!h || draft)) || state === "Stopping…" || state === "stopping"}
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
