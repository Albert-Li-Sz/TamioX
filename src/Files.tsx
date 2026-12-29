import { useEffect, useRef, useState } from "react"
import {
  ArrowUp,
  ArrowLeft,
  ArrowRight,
  RefreshCw,
  FolderPlus,
  Folder,
  File,
  Trash2,
  Pencil,
  Eye,
  EyeOff,
  X,
  RotateCw,
} from "lucide-react"
import { call, stream, stop, t } from "./api"
import { bytes, type Host } from "./model"
import { Modal } from "./Editor"

type Location = { host: string | null; path: string }
type Entry = { name: string; dir: boolean; link: boolean; size: number; modified: number }
type Listing = { path: string; parent: string | null; entries: Entry[] }
type Task = {
  id: string
  from: Location
  to: Location
  name: string
  size: number
  sent: number
  end?: string
  start?: number
}
type Props = {
  drag: (e: Entry | null) => void
  drop: () => void
  index: number
  hosts: Host[]
  initial: string | null
  enable: (host: Host, act: () => void) => void
  location: (l: Location | null) => void
  refresh: number
  send: (e: Entry) => void
  canSend: boolean
}
function Pane({ index, hosts, initial, enable, location, refresh, send, canSend, drag, drop }: Props) {
  const [host, setHost] = useState(initial),
    [listing, setListing] = useState<Listing>()
  const [path, setPath] = useState(""),
    [show, setShow] = useState(false),
    [error, setError] = useState(""),
    [busy, setBusy] = useState(false)
  const [selected, setSelected] = useState<Entry>(),
    [action, setAction] = useState(""),
    [name, setName] = useState("")
  const seq = useRef(0)
  async function browse(dir: string, which = host, op = "") {
    const n = ++seq.current
    setBusy(true)
    setError("")
    location(null)
    setSelected(undefined)
    if (which !== host) {
      setListing(undefined)
      setHost(which)
    }
    try {
      const data = await call<Listing>("browse", {
        location: { host: which, path: dir },
        action: op || null,
        name: op === "mkdir" ? name : selected?.name,
        newName: name,
      })
      if (seq.current !== n) return
      setListing(data)
      setPath(data.path)
      location({ host: which, path: data.path })
    } catch (e) {
      if (seq.current === n) {
        setError(String(e))
        if (which === host && listing) {
          setPath(listing.path)
          location({ host, path: listing.path })
        }
      }
    } finally {
      if (seq.current === n) setBusy(false)
    }
  }
  useEffect(() => {
    if (!action && !busy) void browse(listing?.path ?? "")
  }, [refresh])
  const choose = (id: string) => {
    const target = hosts.find((s) => s.id === id)
    if (target) enable(target, () => void browse("", id))
    else void browse("", null)
  }
  const start = (op: string) => {
    setName(op === "mkdir" ? "" : (selected?.name ?? ""))
    setAction(op)
  }
  const actLabel = action === "mkdir" ? "New Folder" : action === "rename" ? "Rename" : "Delete"
  const child = (entry: Entry) => {
    const base = listing!.path,
      sep = !host && base.includes("\\") ? "\\" : "/"
    return base + (base.endsWith(sep) ? "" : sep) + entry.name
  }
  return (
    <div
      className="pane card"
      onDragOver={(e) => {
        if (canSend) e.preventDefault()
      }}
      onDrop={(e) => {
        e.preventDefault()
        if (canSend) drop()
      }}
    >
      <div className="paneHead">
        <select aria-label={t("Server")} value={host ?? ""} onChange={(e) => choose(e.target.value)}>
          <option value="">{t("Local")}</option>
          {hosts.map((h) => (
            <option key={h.id} value={h.id}>
              {h.name}
            </option>
          ))}
        </select>
        <span className="grow" />
        <button className="icon" title={t("Show hidden files")} onClick={() => setShow((v) => !v)}>
          {show ? <EyeOff /> : <Eye />}
        </button>
        <button
          className="icon"
          title={t("New Folder")}
          disabled={!listing || busy}
          onClick={() => start("mkdir")}
        >
          <FolderPlus />
        </button>
        <button className="icon" title={t("Refresh")} onClick={() => void browse(listing?.path ?? "")}>
          <RefreshCw className={busy ? "spin" : ""} />
        </button>
      </div>
      <form
        className="path"
        onSubmit={(e) => {
          e.preventDefault()
          void browse(path)
        }}
      >
        <button
          type="button"
          className="icon"
          disabled={!listing?.parent || busy}
          title={t("Up")}
          onClick={() => void browse(listing!.parent!)}
        >
          <ArrowUp />
        </button>
        <input
          value={path}
          onChange={(e) => setPath(e.target.value)}
          aria-label={t("Path")}
          spellCheck={false}
        />
      </form>
      {error && <p className="error">{error}</p>}
      <div className="fileRow columns">
        <span>{t("Name")}</span>
        <span>{t("Size")}</span>
        <span>{t("Modified")}</span>
      </div>
      <div className="fileList" aria-busy={busy}>
        {listing?.entries
          .filter((e) => show || !e.name.startsWith("."))
          .map((e) => (
            <button
              key={e.name}
              draggable={!e.link && !busy}
              onDragStart={(event) => {
                drag(e)
                event.dataTransfer.effectAllowed = "copy"
                event.dataTransfer.setData("text/plain", e.name)
              }}
              onDragEnd={() => drag(null)}
              className={"fileRow " + (e.name === selected?.name ? "selected" : "")}
              disabled={busy}
              onClick={() => setSelected(e)}
              onDoubleClick={() => {
                if (e.dir) void browse(child(e))
              }}
              onKeyDown={(k) => {
                if (k.key === "Enter" && e.dir) void browse(child(e))
              }}
            >
              <span>
                {e.dir ? <Folder className="accent" /> : <File />}
                {e.name}
                {e.link ? " ↗" : ""}
              </span>
              <small>{e.dir ? "—" : bytes(e.size)}</small>
              <small>{e.modified ? new Date(e.modified * 1000).toLocaleDateString() : "—"}</small>
            </button>
          ))}
        {!busy && listing?.entries.length === 0 && <p className="muted">{t("Empty folder")}</p>}
      </div>
      <footer>
        <button className="icon" disabled={!selected} title={t("Rename")} onClick={() => start("rename")}>
          <Pencil />
        </button>
        <button
          className="icon danger"
          disabled={!selected}
          title={t("Delete")}
          onClick={() => start("remove")}
        >
          <Trash2 />
        </button>
        <span className="grow" />
        <button
          className="primary"
          disabled={!selected || selected.link || !canSend}
          onClick={() => send(selected!)}
        >
          {index === 1 && <ArrowLeft />}
          {t("Transfer")}
          {index === 0 && <ArrowRight />}
        </button>
      </footer>
      {action && (
        <Modal title={t(actLabel)} close={() => setAction("")}>
          <form
            onSubmit={(e) => {
              e.preventDefault()
              void browse(listing!.path, host, action)
              setAction("")
            }}
          >
            <div className="sheetBody">
              {action === "remove" ? (
                <p>
                  {t("Permanently delete this item?")} <strong>{name}</strong>
                </p>
              ) : (
                <input required value={name} onChange={(e) => setName(e.target.value)} />
              )}
            </div>
            <footer>
              <button type="button" onClick={() => setAction("")}>
                {t("Cancel")}
              </button>
              <button className="primary">{t(actLabel)}</button>
            </footer>
          </form>
        </Modal>
      )}
    </div>
  )
}
export function Files({ host, hosts, enable }: { host: string; hosts: Host[]; enable: Props["enable"] }) {
  const [locations, setLocations] = useState<(Location | null)[]>([null, null]),
    [refresh, setRefresh] = useState(0)
  const [queue, setQueue] = useState<Task[]>([])
  const dragged = useRef<{ index: number; entry: Entry } | null>(null)
  function enqueue(i: number, e: Entry) {
    if (!locations[i] || !locations[1 - i]) return
    setQueue((old) => [
      ...old,
      {
        id: crypto.randomUUID(),
        from: locations[i]!,
        to: locations[1 - i]!,
        name: e.name,
        size: e.dir ? 0 : e.size,
        sent: 0,
      },
    ])
  }
  const current = queue.find((q) => q.end === undefined)
  useEffect(() => {
    if (!current) return
    const { id, from, to, name } = current
    const update = (patch: Partial<Task>) =>
      setQueue((list) => list.map((q) => (q.id === id ? { ...q, ...patch } : q)))
    update({ start: Date.now() })
    return stream("transfer", id, { from, to, name }, (e) => {
      if (e.type === "progress") update({ sent: e.value })
      if (e.type === "end") {
        update({ end: e.value })
        setRefresh((n) => n + 1)
      }
    })
  }, [current?.id])
  return (
    <section className="files">
      <div className="panes">
        {[0, 1].map((i) => (
          <Pane
            key={i}
            index={i}
            hosts={hosts}
            initial={i ? host : null}
            enable={enable}
            refresh={refresh}
            location={(loc) => setLocations((old) => old.map((v, k) => (k === i ? loc : v)))}
            canSend={locations.every(Boolean)}
            send={(e) => enqueue(i, e)}
            drag={(entry) => {
              dragged.current = entry ? { entry, index: i } : null
            }}
            drop={() => {
              const d = dragged.current
              if (d && d.index !== i) enqueue(d.index, d.entry)
              dragged.current = null
            }}
          />
        ))}
      </div>
      {queue.length > 0 && (
        <div className="queue card">
          {queue.map((q) => (
            <div key={q.id} className="inline">
              <strong>{q.name}</strong>
              <span>
                {bytes(q.sent)} {q.size > 0 ? " / " + bytes(q.size) : ""}
              </span>
              {q.id === current?.id && q.size > 0 && <progress value={q.sent} max={q.size} />}
              {q.start && q.end == null && (
                <small>{bytes((q.sent * 1000) / Math.max(1, Date.now() - q.start))}/s</small>
              )}
              <span className="grow" />
              <small className={q.end ? "danger" : ""}>
                {q.end ?? (q.id === current?.id ? t("Transferring") : t("Queued"))}
                {q.end === "" && t("Complete")}
              </small>
              {q.end && (
                <button
                  title={t("Retry")}
                  className="icon"
                  onClick={() =>
                    setQueue((l) =>
                      l.map((v) =>
                        v === q ? { ...q, id: crypto.randomUUID(), end: undefined, sent: 0 } : v,
                      ),
                    )
                  }
                >
                  <RotateCw />
                </button>
              )}
              <button
                title={t("Close")}
                className="icon"
                onClick={() =>
                  q.id === current?.id ? void stop(q.id) : setQueue((l) => l.filter((v) => v.id !== q.id))
                }
              >
                <X />
              </button>
            </div>
          ))}
        </div>
      )}
    </section>
  )
}
