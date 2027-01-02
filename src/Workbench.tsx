import { useEffect, useRef, useState } from "react"
import { ChevronRight, FolderOpen, Layers, Search, Tag, TerminalSquare, Trash2 } from "lucide-react"
import { call, desktop, t } from "./api"
import { Modal } from "./EditorFrame"
import { Environment } from "./Environment"
import { displayName, usePreferences } from "./preferences"
import { endpoint, hostForProtocol, protocolsForCategory, type Catalog, type Host, type Snippet } from "./model"
import type { Owner } from "./sessionModel"
import { newBook, validBook, type Book, type Layout, type WindowRef } from "./workspaceModel"
import "./workbench.css"

interface Props {
  start: "commands" | "layouts"
  close: () => void
  book: Book
  update: (patch: Partial<Book>) => void
  blocked: (key: string) => boolean
  layout: Layout
  owners: Owner[]
  catalog: Catalog
  go: (page: string) => void
  connect: (host: Host) => void
  local: () => void
  preview: (snippet: Snippet) => void
  restore: (layout: Layout, selected: Set<string>) => void
  tmux: (host: Host, name: string, create: boolean) => void
}

function title(tool: WindowRef["tool"]) {
  return t(({ monitor: "Monitor", files: "Files", terminal: "Terminal", desktop: "Desktop" })[tool])
}

export function Workbench(props: Props) {
  const { book, owners, layout, catalog, update, close } = props
  const [mode, show] = useState<"commands" | "layouts" | "marks" | "tmux">(props.start)
  const [query, search] = useState("")
  const [cursor, select] = useState(0)
  const [name, rename] = useState("")
  const [chosen, choose] = useState(book.last ?? book.saved[0])
  const [inbox, receive] = useState<Layout[]>([])
  const [syncError, warn] = useState(false)
  useEffect(() => {
    if (mode !== "layouts" || !desktop) return
    void call<Layout[]>("shared_layouts").then(saved => {
      if (!validBook({ ...newBook(), saved })) throw Error()
      receive(saved)
    }).catch(() => warn(true))
  }, [mode])
  const [skipped, skip] = useState(new Set<string>())
  const [target, setTarget] = useState("")
  const [color, setColor] = useState("#de5348")
  const { redact } = usePreferences()
  const hosts = catalog.hosts
  const results = useRef<HTMLDivElement>(null)
  const groupList = Array.from(new Set(hosts.map(h => h.group)))
  const [group, setGroup] = useState<string>()
  const [server, pick] = useState<Host>()
  const [list, setList] = useState<string[]>([])
  const [status, setStatus] = useState("")
  const [loading, setLoading] = useState(false)
  const prefix = navigator.platform.startsWith("Mac") ? "⌘⇧" : "Ctrl+Shift+"
  const shortcut = prefix + book.shortcut
  const finish = (fn: () => void) => { close(); fn() }
  const actions = [
    { label: t("Workspaces"), icon: <Layers />, run: () => show("layouts") },
    { label: t("Environment labels"), icon: <Tag />, run: () => show("marks") },
    { label: t("tmux sessions"), icon: <TerminalSquare />, run: () => show("tmux") },
    { label: t("Local Terminal"), icon: <TerminalSquare />, run: () => finish(props.local) },
    ...[["home", "Overview"], ["host", "Servers"], ["audit", "MCP Audit"], ["settings", "Settings"]].map(([page, key]) =>
      ({ label: t(key), icon: <ChevronRight />, run: () => finish(() => props.go(page)) })),
  ]
  const rows = [
    ...actions.map(a => ({ ...a, kind: t("Actions"), host: "" })),
    ...owners.flatMap(o => o.routes.map(r => ({
      label: (o.host ? displayName(o.host) : t("Local Terminal")) + " · " + title(r.tool) +
        (r.shell?.tmux ? " · " + r.shell.tmux : ""),
      host: o.host?.id, kind: t("Sessions"), icon: <FolderOpen />, run: () => finish(() => props.go(r.id)),
    }))),
    ...hosts.map(h => ({ label: displayName(h), host: h.id, kind: t("Server"), icon: <TerminalSquare />,
      run: () => finish(() => props.connect(h)) })),
    ...catalog.snippets.map(s => ({ label: s.name, host: "", kind: t("Preview snippet"), icon: <ChevronRight />,
      run: () => finish(() => props.preview(s)) })),
  ].filter(row => (row.kind + " " + row.label).toLowerCase().includes(query.toLowerCase().trim()))
  useEffect(() => {
    results.current?.querySelector("[aria-selected=true]")?.scrollIntoView({ block: "nearest" })
  }, [cursor, query])
  const available = chosen?.windows.map(w => {
    const host = hosts.find(h => h.id === w.host)
    const ok = !w.host || (host && protocolsForCategory(host, w.tool).includes(w.protocol) &&
      hostForProtocol(host, w.protocol).auth !== "pending")
    return { w, host, ok }
  }) ?? []
  const selected = new Set(available.filter(({ w, ok }) => ok && !skipped.has(w.id)).map(({ w }) => w.id))
  function mark(remove: boolean) {
    const marks = { ...book.marks }
    if (remove) delete marks[target]
    else marks[target] = { name: name.trim(), color }
    update({ marks })
    close()
  }
  async function discover(host: Host) {
    const h = hostForProtocol(host, "ssh")
    const expected = { host: h.id, username: h.username, endpoint: endpoint(h), pin: catalog.known[endpoint(h)] }
    setList([])
    setLoading(true)
    try {
      const names = await call<string[]>("tmux_sessions", { expected })
      setList(names)
      setStatus(names.length ? "" : t("No matching sessions."))
    } catch (e) {
      setStatus(String(e).includes("tmux is not installed") ? t("tmux is not installed on this server.") : t("Connection failed."))
    } finally { setLoading(false) }
  }
  const dialogName = { commands: t("Command palette"), layouts: t("Workspaces"), marks: t("Environment labels"), tmux: t("tmux sessions") }[mode]
  return <Modal title={dialogName} className="workbench" close={close} dismissOnBackdrop={mode === "commands"}>
    {mode === "commands" && <>
      <div className="wbSearch">
        <Search /><input aria-label={t("Search")} placeholder={t("Search servers, sessions, snippets and actions")}
          value={query} onChange={e => { search(e.target.value); select(0) }}
          onKeyDown={e => {
            if (e.nativeEvent.isComposing || !rows.length) return
            if (e.key === "Enter") { e.preventDefault(); rows[cursor]?.run() }
            if (e.key === "ArrowDown" || e.key === "ArrowUp") {
              e.preventDefault()
              select((cursor + rows.length + (e.key === "ArrowDown" ? 1 : -1)) % rows.length)
            }
          }} />
      </div>
      <div className="sheetBody wbList" ref={results} role="listbox" aria-label={dialogName}>
        {rows.map((row, i) => <button key={i} role="option" aria-selected={cursor === i}
          onClick={row.run} onFocus={() => select(i)}>{row.icon}<bdi>{row.label}</bdi>
          <Environment id={row.host}/><small>{row.kind}</small></button>)}
        {!rows.length && <p>{t("No results")}</p>}
      </div>
      <footer><label>{t("Shortcut")} <select value={book.shortcut} title={shortcut}
        onChange={e => update({ shortcut: e.target.value })}>
        {Array.from("ABCDEFGHIJKLMNOPQRSTUVWXYZ").map(k =>
          <option key={k} value={k} disabled={props.blocked(k)}>{prefix + k}</option>)}
      </select></label>{props.blocked(book.shortcut) && <small>{t("Used by the terminal")}</small>}</footer>
    </>}
    {mode === "layouts" && <>
      <div className="sheetBody wbStack">
        <div className="wbLine">
          <input placeholder={t("New workspace name")} maxLength={64} value={name} onChange={e => rename(e.target.value)} />
          <button className="border" disabled={!name.trim() || !layout.windows.length || book.saved.some(w => w.name === name.trim())}
            onClick={() => {
              const saved = { ...layout, key: crypto.randomUUID(), name: name.trim() }
              update({ saved: [...book.saved, saved] })
              choose(saved); skip(new Set()); rename("")
            }}>{t("Save layout")}</button>
        </div>
        {!layout.windows.length && <small>{t("Open a session to save a layout.")}</small>}
        {syncError && <small role="alert">{t("Could not load shared workspaces.")}</small>}
        {inbox.length > 0 && <div className="wbList"><small>{t("From other devices")}</small>
          {inbox.map((layout, i) => <button key={i} aria-selected={chosen === layout} onClick={() => {
            choose(layout)
            skip(new Set(layout.windows.map(w => w.id)))
          }}><Layers/><bdi>{layout.name}</bdi><small>{layout.windows.length}</small></button>)}
        </div>}
        {chosen && <>
          <div className="wbLine">
            <select aria-label={t("Workspaces")} value={inbox.includes(chosen) ? "shared:" : "local:" + chosen.name} onChange={e => {
              choose(book.saved.find(w => "local:" + w.name === e.target.value) ?? book.last!)
              skip(new Set())
            }}>
              {inbox.includes(chosen) && <option value="shared:" disabled>{chosen.name}</option>}
              {book.last && <option value="local:">{t("Last workspace")}</option>}
              {book.saved.map(w => <option key={w.name} value={"local:" + w.name}>{w.name}</option>)}
            </select>
            <button className="icon" disabled={inbox.includes(chosen)} aria-label={t("Remove layout")} onClick={() => {
              const saved = book.saved.filter(w => w.name !== chosen.name)
              const last = chosen.name ? book.last : undefined
              choose(last ?? saved[0]); skip(new Set())
              update({ saved, last })
            }}><Trash2/></button>
          </div>
          <small>{t("Only selected sessions will reconnect. Startup snippets will be skipped.")}</small>
          {chosen.split && <strong>{chosen.split.stacked ? t("Top and bottom") : t("Side by side")} · {chosen.split.ratio}%</strong>}
          {available.map(({ w, host, ok }) =>
            <label className="wbLine wbChoice" key={w.id}>
              <input type="checkbox" disabled={!ok} checked={selected.has(w.id)} onChange={() => {
                const next = new Set(skipped)
                if (next.has(w.id)) next.delete(w.id)
                else next.add(w.id)
                skip(next)
              }}/>
              <bdi>{host ? displayName(host) : w.host ? t("Server unavailable") : t("Local Terminal")}</bdi>
              <Environment id={w.host}/><small>{!ok ? t("Unavailable") : (w.tmux ?? title(w.tool))}</small>
            </label>)}
        </>}
      </div>
      <footer>
        <button className="border" onClick={close}>{t("Cancel")}</button>
        <button className="primary" disabled={!selected.size} onClick={() => finish(() => props.restore(chosen, selected))}>{t("Restore selected")}</button>
      </footer>
    </>}
    {(mode === "marks" || mode === "tmux") && <div className="sheetBody wbStack">
      <select aria-label={t("Group")} value={group ?? "-"} disabled={loading} onChange={e => {
        setGroup(e.target.value); setTarget(""); pick(undefined); setStatus(""); setList([]); rename("")
      }}>
        <option value="-" disabled>{t("Choose a group")}</option>
        {groupList.map(g => <option value={g} key={g}>{redact === "all" ? "•••" : g || t("Ungrouped")}</option>)}
      </select>
      {group !== undefined && <select aria-label={t("Server")} disabled={loading} value={target} onChange={e => {
        const key = e.target.value
        setTarget(key); pick(hosts.find(h => "h:" + h.id === key))
        setStatus(""); setList([]); rename(book.marks[key]?.name ?? ""); setColor(book.marks[key]?.color ?? "#de5348")
      }}>
        <option value="" disabled>{t("Select a server")}</option>
        {mode === "marks" && <option value={"g:" + group}>{t("Entire group")}</option>}
        {hosts.filter(h => h.group === group && (mode === "marks" || protocolsForCategory(h, "terminal").includes("ssh"))).map(h =>
          <option value={"h:" + h.id} key={h.id}>{displayName(h)}</option>)}
      </select>}
      {mode === "marks" && target && <>
        <div className="wbLine">{[[t("Production"), "#de5348"], [t("Testing"), "#e39b29"], [t("Development"), "#249976"]].map(([label, c]) =>
          <button className="border" key={label} onClick={() => { rename(label); setColor(c) }}>{label}</button>)}</div>
        <div className="wbLine"><input type="color" aria-label={t("Color")} value={color} onChange={e => setColor(e.target.value)} />
          <input aria-label={t("Environment")} placeholder={t("Environment")} maxLength={24} value={name} onChange={e => rename(e.target.value)} /></div>
        <div className="wbLine">
          <button className="border" disabled={!book.marks[target]} onClick={() => mark(true)}>{t("Remove label")}</button>
          <button className="primary" disabled={!name.trim()} onClick={() => mark(false)}>{t("Save")}</button>
        </div>
      </>}
      {mode === "tmux" && server && <>
        <small>{t("Detach with Ctrl+B, then D. Only simple session names are supported.")}</small>
        <div className="wbLine">
          <button className="border" onClick={() => finish(() => props.tmux(server, "", false))}>{t("Open SSH")}</button>
          <button className="border" disabled={loading || !catalog.known[endpoint(hostForProtocol(server, "ssh"))]} onClick={() => void discover(server)}>{t("List sessions")}</button>
        </div>
        <small>{loading ? t("Loading…") : status || (!catalog.known[endpoint(hostForProtocol(server, "ssh"))] ? t("Verify the server over SSH first.") : "")}</small>
        {list.map(session => <button key={session} className="border" onClick={() => finish(() => props.tmux(server, session, false))}>{t("Attach")} · {session}</button>)}
        <div className="wbLine">
          <input placeholder={t("Session name")} maxLength={64} value={name} onChange={e => rename(e.target.value)}/>
          <button className="primary" disabled={!/^(?!-)[\w-]{1,64}$/.test(name) || list.includes(name)}
            onClick={() => finish(() => props.tmux(server, name, true))}>{t("Create")}</button>
        </div>
      </>}
    </div>}
  </Modal>
}
