import { version } from "../package.json"
import { AgentMode, AgentSettings } from "./Agent"
import { Backup } from "./Backup"
import { listen } from "@tauri-apps/api/event"
import { lazy, Suspense, useEffect, useState } from "react"
import { createRoot } from "react-dom/client"
import {
  House,
  Settings,
  PanelLeft,
  Terminal,
  Folder,
  X,
  Plus,
  Search,
  FileInput,
  ShieldCheck,
  Trash2,
  Pencil,
  ChevronRight,
  SquareTerminal,
} from "lucide-react"
import { call, desktop, edit, language, load, stop, stream, t } from "./api"
import {
  empty,
  endpoint,
  quick,
  type Host,
  type Catalog,
  type Item,
  type Kind,
  type Snippet,
  type Forward,
} from "./model"
import { Editor, Modal, kinds, type Draft } from "./Editor"
import { Import } from "./Import"
import { Home, Manage, icons, labels, useMetrics } from "./Home"
import { Files } from "./Files"
import type { Shell } from "./Terminal"
const TerminalPane = lazy(() => import("./Terminal").then((m) => ({ default: m.TerminalPane })))
import "./style.css"

type Page = string
type Question = { title: string; body: string; label: string; act: () => void; danger?: boolean }
type Preference = "theme" | "monitor" | "font" | "language"
function App() {
  const [catalog, setCatalog] = useState<Catalog>(empty)
  const [loaded, setLoaded] = useState(false),
    [failure, setFailure] = useState("")
  const [page, setPage] = useState<Page>("home"),
    [sidebar, setSidebar] = useState(true)
  const [search, setSearch] = useState(""),
    [group, setGroup] = useState(""),
    [selected, setSelection] = useState<string[]>([])
  const [draft, setDraft] = useState<Draft>(),
    [importing, setImporting] = useState(false)
  const [shells, setShells] = useState<Shell[]>([]),
    [files, setFiles] = useState<string[]>([])
  const [menu, setMenu] = useState<Host>(),
    [question, ask] = useState<Question>(),
    [snippet, run] = useState<Snippet>()
  const [busy, setBusy] = useState(""),
    [error, setError] = useState("")
  const [theme, setTheme] = useState(localStorage.getItem("theme") || "system")
  const [font, setFont] = useState(+(localStorage.getItem("font") || 14))
  const [poll, setPoll] = useState(localStorage.getItem("monitor") !== "false")
  const [active, setActive] = useState<Record<string, string>>({})
  const metrics = useMetrics(catalog, poll)
  const groups = [...new Set(catalog.hosts.map((h) => h.group).filter(Boolean))].sort()
  const kind: Kind = Object.hasOwn(kindsMap, page) ? (page as Kind) : "host"
  const items = catalog[kindsMap[kind]]
  const filtered = items.filter((item) => {
    if (page === "home" && group && "group" in item && item.group !== group) return false
    return Object.values(item).join(" ").toLowerCase().includes(search.trim().toLowerCase())
  })
  const manage = Object.hasOwn(kindsMap, page)
  const hostId = shells.find((s) => s.id === page)?.host ?? (page.startsWith("files-") ? page.slice(6) : "")
  const host = catalog.hosts.find((h) => h.id === hostId)
  const report = (e: unknown) => {
    setError(String(e))
    setBusy("")
  }
  function reload() {
    setFailure("")
    load()
      .then((c) => {
        setCatalog(c)
        setLoaded(true)
      })
      .catch((e) => setFailure(String(e)))
  }
  useEffect(reload, [])
  useEffect(() => {
    if (!desktop) return
    const handler = listen<string>("navigation", ({ payload }) => {
      if (payload === "terminal") shell()
      else go(payload)
    })
    return () => {
      void handler.then((dispose) => dispose())
    }
  }, [])
  useEffect(() => {
    document.documentElement.dataset.theme = theme
  }, [theme])
  function prefer(key: Preference, val: string) {
    localStorage.setItem(key, val)
    if (key === "theme") setTheme(val)
    if (key === "monitor") setPoll(val === "true")
    if (key === "font") setFont(+val)
    if (key === "language") location.reload()
  }
  function select(id: string) {
    setSelection(id ? [id] : [])
  }
  function go(next: string) {
    setPage(next)
    setSearch("")
    setGroup("")
    select("")
  }
  function closeSession(id: string) {
    setShells((old) => old.filter((s) => s.id !== id))
    setFiles((old) => old.filter((h) => "files-" + h !== id))
    if (page === id) go("home")
  }
  function enable(h: Host, act: () => void, c = catalog) {
    setMenu(undefined)
    if (h.auth === "pending") {
      setDraft({ kind: "host", item: h })
      return
    }
    if (c.known[endpoint(h)]) {
      act()
      return
    }
    setBusy(t("Checking host key…"))
    call<string>("probe", { host: h.id })
      .then((fingerprint) => {
        setBusy("")
        ask({
          title: t("Verify host key"),
          label: t("Trust and connect"),
          body: `${h.address} · ${h.port}\n\n${fingerprint}\n\n${t("Check this fingerprint with the server owner before you continue. A changed key will block future connections.")}`,
          act: () =>
            void edit("trust", { id: h.id, endpoint: endpoint(h), fingerprint })
              .then((next) => {
                setCatalog(next)
                act()
              })
              .catch(report),
        })
      })
      .catch(report)
  }
  function shell(h?: Host, initial?: string) {
    const id = crypto.randomUUID()
    setShells((old) => [...old, { id, host: h?.id, name: h?.name ?? t("Local Terminal"), initial }])
    go(id)
  }
  function showFiles(h: Host) {
    enable(h, () => {
      setFiles((old) => (old.includes(h.id) ? old : [...old, h.id]))
      go("files-" + h.id)
    })
  }
  const act = { open: (h: Host) => enable(h, () => shell(h)), files: showFiles, more: setMenu, enable }
  function done(c: Catalog, open?: Host) {
    select("")
    setCatalog(c)
    setDraft(undefined)
    setGroup("")
    setSearch("")
    if (open) enable(open, () => shell(open), c)
  }
  function remove(item: Item) {
    setMenu(undefined)
    if (files.includes(item.id) || shells.some((s) => s.host === item.id)) {
      report(t("Close this server’s sessions first."))
      return
    }
    ask({
      title: t("Delete"),
      body: item.name,
      label: t("Delete"),
      danger: true,
      act: () => void edit("delete", item.id).then(done).catch(report),
    })
  }
  function removeSelected() {
    const hosts = filtered.filter((h) => selected.includes(h.id))
    if (!hosts.length) return
    if (hosts.some((h) => files.includes(h.id) || shells.some((s) => s.host === h.id))) {
      report(t("Close this server’s sessions first."))
      return
    }
    ask({
      title: t("Delete") + " · " + hosts.length,
      body: hosts.map((item) => item.name).join("\n"),
      label: t("Delete"),
      danger: true,
      act: () =>
        void edit(
          "deletehosts",
          hosts.map((h) => h.id),
        )
          .then(done)
          .catch(report),
    })
  }
  function toggle(rule: Forward) {
    if (active[rule.id]) {
      void stop(rule.id)
      return
    }
    const h = catalog.hosts.find((h) => h.id === rule.host)!
    enable(h, () => {
      const id = rule.id
      setActive((o) => ({ ...o, [id]: "Connecting…" }))
      stream("forward", id, { rule: id }, (e) => {
        if (e.type === "ready") setActive((o) => ({ ...o, [id]: "Running" }))
        if (e.type === "end") {
          setActive((o) => ({ ...o, [id]: "" }))
          if (e.value) report(e.value)
        }
      })
    })
  }
  function create() {
    const initial = kind === "host" && search ? (quick(search) ?? undefined) : undefined
    setDraft({ kind, initial })
  }
  useEffect(() => {
    function key(e: KeyboardEvent) {
      if (document.querySelector("dialog[open]")) return
      if (e.key === "Escape") {
        select("")
        setSearch("")
        return
      }
      if (page === "home" && !(e.target as Element)?.closest("input,textarea,select")) {
        if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "a") {
          e.preventDefault()
          setSelection(filtered.map((h) => h.id))
          return
        }
        if ((e.key === "Delete" || e.key === "Backspace") && selected.length) {
          e.preventDefault()
          removeSelected()
          return
        }
      }
      if (!(e.metaKey || e.ctrlKey)) return
      // Preserve Ctrl-W, Ctrl-T and other readline commands in a terminal.
      if (!e.metaKey && !e.shiftKey && (e.target as Element)?.closest(".termRoot")) return
      switch (e.key.toLowerCase()) {
        case "n":
          setDraft({ kind: "host" })
          break
        case "t":
          shell()
          break
        case ",":
          go("settings")
          break
        case "f":
          document.getElementById("search")?.focus()
          break
        case "w":
          if (!manage && page !== "home" && page !== "settings") closeSession(page)
          else return
          break
        default:
          return
      }
      e.preventDefault()
    }
    window.addEventListener("keydown", key)
    return () => window.removeEventListener("keydown", key)
  })
  return (
    <main className={sidebar ? "layout" : "layout collapsed"}>
      {sidebar && (
        <nav>
          <div className="navTop" data-tauri-drag-region="">
            <button title={t("Toggle Sidebar")} className="icon" onClick={() => setSidebar(false)}>
              <PanelLeft />
            </button>
          </div>
          <div className="navScroll">
            <button className={page === "home" ? "chosen" : ""} onClick={() => go("home")}>
              <House />
              {t("Home")}
            </button>
            <h3>{t("Manage")}</h3>
            {(Object.keys(labels) as Kind[]).map((k) => {
              const Icon = icons[k]
              return (
                <button key={k} className={page === k ? "chosen" : ""} onClick={() => go(k)}>
                  <Icon />
                  {t(labels[k])}
                  <small>{catalog[kindsMap[k]].length}</small>
                </button>
              )
            })}
            {(shells.length + files.length > 0 || !navigator.platform.startsWith("Mac")) && (
              <h3>
                {t("Sessions")}
                <button title={t("New Local Terminal")} className="icon" onClick={() => shell()}>
                  <Plus />
                </button>
              </h3>
            )}
            {[
              ...shells,
              ...files.map((id) => ({
                id: "files-" + id,
                name: catalog.hosts.find((h) => h.id === id)?.name,
              })),
            ].map((s) => (
              <div key={s.id} className={"session " + (page === s.id ? "chosen" : "")}>
                <button onClick={() => go(s.id)}>
                  {s.id.startsWith("files-") ? <Folder /> : <Terminal />}
                  <span>{s.name}</span>
                </button>
                <button className="icon" title={t("Close Session")} onClick={() => closeSession(s.id)}>
                  <X />
                </button>
              </div>
            ))}
          </div>
          <button className={page === "settings" ? "chosen" : ""} onClick={() => go("settings")}>
            <Settings />
            {t("Settings")}
          </button>
        </nav>
      )}
      <div className="main">
        <header data-tauri-drag-region="">
          {!sidebar && (
            <button title={t("Toggle Sidebar")} className="icon reveal" onClick={() => setSidebar(true)}>
              <PanelLeft />
            </button>
          )}
          {page === "home" && groups.length > 0 && (
            <div className="groups segments">
              {["", ...groups].map((g) => (
                <button
                  key={g}
                  className={group === g ? "active" : ""}
                  onClick={() => {
                    select("")
                    setGroup(g)
                  }}
                >
                  {g || t("All")}
                </button>
              ))}
            </div>
          )}
          <span data-tauri-drag-region="" className="grow" />
          {host && (
            <>
              <strong>{host.name}</strong>
              <div className="segments">
                <button
                  className={!page.startsWith("files-") ? "active" : ""}
                  onClick={() => {
                    const s = shells.find((s) => s.host === host.id)
                    s ? go(s.id) : act.open(host)
                  }}
                >
                  {t("Terminal")}
                </button>
                <button className={page.startsWith("files-") ? "active" : ""} onClick={() => showFiles(host)}>
                  {t("Files")}
                </button>
                <button
                  onClick={() => {
                    go("home")
                    select(host.id)
                  }}
                >
                  {t("Monitor")}
                </button>
              </div>
              <span className="grow" data-tauri-drag-region="" />
            </>
          )}
          {page === "host" && (
            <button
              className="icon"
              title={t("Import from Tamio or SSH Config")}
              onClick={() => setImporting(true)}
            >
              <FileInput />
            </button>
          )}
          {(manage || page === "home") && (
            <>
              <button className="primary new" onClick={create} title={t("New " + kinds[kind])}>
                <Plus />
                {t("New")}
              </button>
              <div className="search">
                <Search />
                <input
                  id="search"
                  value={search}
                  placeholder={t("Search " + labels[kind].toLowerCase())}
                  onChange={(e) => {
                    select("")
                    setSearch(e.target.value)
                  }}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" && kind === "host" && search) {
                      if (filtered.length === 1) act.open(filtered[0] as Host)
                      else if (quick(search)) create()
                    }
                  }}
                />
                {search && (
                  <button className="icon" title={t("Clear")} onClick={() => setSearch("")}>
                    <X />
                  </button>
                )}
              </div>
            </>
          )}
          {!manage && page !== "home" && page !== "settings" && (
            <button className="icon" title={t("New Local Terminal")} onClick={() => shell()}>
              <SquareTerminal />
            </button>
          )}
        </header>
        {failure && (
          <div className="error">
            {failure} <button onClick={reload}>{t("Retry")}</button>
          </div>
        )}
        {loaded && page === "home" && (
          <Home
            hosts={filtered as Host[]}
            act={act}
            selected={selected}
            select={setSelection}
            catalog={catalog}
            metrics={metrics}
            poll={poll}
            create={create}
          />
        )}
        {loaded && manage && (
          <Manage
            kind={kind}
            list={filtered}
            catalog={catalog}
            act={act}
            metrics={metrics}
            newItem={create}
            filtered={items.length > 0}
            change={(item) => setDraft({ kind, item })}
            remove={remove}
            run={run}
            toggle={toggle}
            active={active}
          />
        )}
        <Suspense fallback={<p className="muted">{t("Loading…")}</p>}>
          {shells.map((s) => (
            <TerminalPane
              key={s.id}
              active={s.id === page}
              shell={s}
              snippets={catalog.snippets}
              font={font}
            />
          ))}
        </Suspense>
        {files.map((id) => (
          <div key={id} className="filesPage" hidden={page !== "files-" + id}>
            <Files host={id} hosts={catalog.hosts} enable={enable} />
          </div>
        ))}
        {page === "settings" && (
          <div className="page settings">
            <h1>{t("Settings")}</h1>
            <h2>{t("General")}</h2>
            <div className="card preferences">
              <label>
                {t("Appearance")}
                <select value={theme} onChange={(e) => prefer("theme", e.target.value)}>
                  {["system", "light", "dark"].map((v) => (
                    <option key={v} value={v}>
                      {t(v)}
                    </option>
                  ))}
                </select>
              </label>
              <label>
                {t("Language")}
                <select
                  value={language}
                  onChange={(e) => prefer("language", e.target.value)}
                  disabled={!!(files.length || shells.length || Object.values(active).some(Boolean))}
                >
                  <option value="en">English</option>
                  <option value="zh">简体中文</option>
                </select>
              </label>
              <label>
                {t("Terminal font size")}
                <select value={font} onChange={(e) => prefer("font", e.target.value)}>
                  {[11, 12, 13, 14, 15, 16, 18, 20, 24, 28, 32].map((v) => (
                    <option key={v}>{v}</option>
                  ))}
                </select>
              </label>
              <label>
                {t("Live server status")}
                <input
                  type="checkbox"
                  checked={poll}
                  onChange={(e) => prefer("monitor", String(e.target.checked))}
                />
              </label>
            </div>
            <h2>{t("Import from Tamio")}</h2>
            <div className="card preferences">
              <div className="inline">
                <p className="grow">
                  {t("Preview servers, identities, snippets and port forwards before importing.")}
                </p>
                <button className="border" onClick={() => setImporting(true)}>
                  <FileInput />
                  {t("Import from Tamio")}
                </button>
              </div>
            </div>
            <Backup update={setCatalog} />
            <AgentSettings />
            <h2>{t("Known Hosts")}</h2>
            <div className="card preferences">
              {Object.keys(catalog.known).length === 0 && <p>{t("No saved host keys")}</p>}
              {Object.entries(catalog.known).map(([key, value]) => (
                <div className="inline" key={key}>
                  <div>
                    {key}
                    <code className="sub">{value}</code>
                  </div>
                  <span className="grow" />
                  <button
                    className="border"
                    onClick={() =>
                      ask({
                        title: t("Forget host key?"),
                        body: key,
                        label: t("Forget"),
                        danger: true,
                        act: () => void edit("forget", key).then(done).catch(report),
                      })
                    }
                  >
                    {t("Forget")}
                  </button>
                </div>
              ))}
            </div>
            <h2>{t("About")}</h2>
            <div className="card preferences">
              <strong>TamioX {version}</strong>
              <p>
                {desktop ? "Tauri · Rust · React · xterm.js" : t("Open the desktop app to use this feature.")}
              </p>
              <details>
                <summary>{t("Acknowledgements")}</summary>
                <strong>{t("Contributors")}</strong>
                <p>
                  @Albert-Li-Sz · @mizorewww · @missuo · @Lakr233 · @sarkrui · @delete-cloud · @SukkaW · @thedavidweng ·
                  @FahimFBA · @pengpercy · @NyaMisty · @FaiChou
                </p>
                <strong>{t("Based on")}</strong>
                <p>missuo/tamio · mizorewww/catussh · Lakr233/Rayon</p>
                <p>libssh2 · portable-pty · SQLite · Lucide · Simple Icons</p>
              </details>
            </div>
          </div>
        )}
      </div>
      {draft && <Editor draft={draft} catalog={catalog} done={done} close={() => setDraft(undefined)} />}
      {importing && <Import catalog={catalog} done={done} close={() => setImporting(false)} />}
      {menu && (
        <Modal title={menu.name} close={() => setMenu(undefined)}>
          <div className="menu">
            <button onClick={() => act.open(menu)}>
              <Terminal />
              {t("Terminal")}
            </button>
            <button onClick={() => act.files(menu)}>
              <Folder />
              {t("Files")}
            </button>
            <button
              onClick={() => {
                setDraft({ kind: "host", item: menu })
                setMenu(undefined)
              }}
            >
              <Pencil />
              {t("Edit")}
            </button>
            <button className="danger" onClick={() => remove(menu)}>
              <Trash2 />
              {t("Delete")}
            </button>
          </div>
        </Modal>
      )}
      {snippet && (
        <Modal title={t("Run") + " · " + snippet.name} close={() => run(undefined)}>
          <div className="menu">
            <pre>{snippet.code}</pre>
            <strong>{t("Select a server")}</strong>
            {catalog.hosts.map((h) => (
              <button
                key={h.id}
                onClick={() => {
                  run(undefined)
                  enable(h, () => shell(h, snippet.code))
                }}
              >
                {h.name}
                <ChevronRight />
              </button>
            ))}
            {!catalog.hosts.length && <p>{t("No servers yet")}</p>}
          </div>
        </Modal>
      )}
      {question && (
        <Modal title={question.title} close={() => ask(undefined)}>
          <p className="message">{question.body}</p>
          <footer>
            <button onClick={() => ask(undefined)}>{t("Cancel")}</button>
            <button
              className={"primary " + (question.danger ? "destructive" : "")}
              onClick={() => {
                ask(undefined)
                question.act()
              }}
            >
              {!question.danger && <ShieldCheck />}
              {question.label}
            </button>
          </footer>
        </Modal>
      )}
      {busy && <div className="notice">{busy}</div>}
      {error && (
        <Modal title={t("TamioX")} close={() => setError("")}>
          <p className="message">{error}</p>
          <footer>
            <button className="primary" onClick={() => setError("")}>
              {t("OK")}
            </button>
          </footer>
        </Modal>
      )}
    </main>
  )
}
const kindsMap = { host: "hosts", identity: "identities", forward: "forwards", snippet: "snippets" } as const

createRoot(document.getElementById("root")!).render(<AgentMode standard={<App />} />)
