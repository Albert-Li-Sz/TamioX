import { Comparison } from "./FileReview"
import { Environment } from "./Environment"
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
} from "react"
import { AlertTriangle, Copy, Folder, LoaderCircle, Move, X } from "lucide-react"
import { call, choosePath, choosePaths, t } from "./api"
import { endpoint, hostForProtocol } from "./model"
import { Modal } from "./EditorFrame"
import { clipboardFiles, createExportFolder, listenFileDrop } from "./fileNative"
import { FilePane, type PaneView, type FilesProps, type TransferIntent } from "./FilePane"
import {
  fileError,
  folderTitle,
  rejectedSessions,
  revokeSession,
  type Rejected,
  TransferBar,
  transfers,
} from "./FileTransfers"
import { activeTransfer } from "./fileQueue"
import { arrivalPane } from "./filePaneModel"
import { dropFolder } from "./fileTableModel"
import {
  child,
  fileTargets,
  listedFolder,
  serverChanged,
  sessionRejected,
  validLocation,
  validTransfer,
  planTransfers,
  sameFolder,
  transferRequests,
  type Collision,
  type FileLocation,
  type FileSource,
  type Listing,
} from "./fileOperations"
import "./files.css"

export {
  hasActiveTransfers,
  cancelTransfers,
  reconcileFileTransfers,
  stopTransfersForQuit,
} from "./FileTransfers"

type Prompt = ReturnType<typeof planTransfers> & {
  target: FileLocation
  move: boolean
  retry?: string[]
  resume?: boolean
  exported?: boolean
  links: FileSource[]
}

function TransferPrompt({
  prompt,
  title,
  submit,
  close,
}: {
  prompt: Prompt
  title: string
  submit: (choices: Collision[], skipLinks: boolean) => void
  close: () => void
}) {
  const { plan, conflicts, move, target, replace, merge, links } = prompt
  const [skipLinks, setSkipLinks] = useState(false)
  const copiesFolders = !move && plan.some((row) => row.source.entry.dir)
  const replacesTree = conflicts.some((row) => row.replaceTree)
  const mergesOnReplace = conflicts.some((row) => row.mergeable && !row.replaceTree)
  const [individual, setIndividual] = useState(false)
  const [choices, setChoices] = useState<Collision[]>(() =>
    plan.map((row) => (row.conflict ? "keepBoth" : "fail")),
  )
  const settle = (choice: Collision) =>
    submit(
      plan.map(() => choice),
      skipLinks,
    )
  const verb = move ? "Move" : target.host === null ? "Copy" : "Upload"
  return (
    <Modal title={t(conflicts.length ? "Items already exist" : "Confirm transfer")} close={close} wide>
      <div className="sheetBody fb-question">
        <div className="fb-target">
          <Folder />{" "}
          <bdi>
            {title} <Environment id={target.host ?? undefined}/> · {target.path}
          </bdi>
        </div>
        <p>
          {conflicts.length
            ? t("Choose how to handle existing items in this folder.")
            : t("Copy these items to this folder?")}
        </p>
        <div className="fb-review">
          {plan.map(({ source, conflict, mergeable, replaceable, replaceTree, taken }, i) => {
            const path = child(source.from, source.entry.name)
            return (
              <div key={i}>
                {conflict && <AlertTriangle className="fb-warning" />}
                <bdi title={path}>
                  {path}
                  {taken && taken.name !== source.entry.name && <small> → {taken.name}</small>}
                </bdi>
                {individual && conflict && (
                  <select
                    aria-label={source.entry.name}
                    value={choices[i]}
                    onChange={(e) =>
                      setChoices((old) =>
                        old.map((choice, index) => (index === i ? (e.target.value as Collision) : choice)),
                      )
                    }
                  >
                    <option value="keepBoth">{t("Keep Both")}</option>
                    <option value="skip">{t("Skip")}</option>
                    {mergeable && <option value="merge">{t("Merge")}</option>}
                    {replaceable && !(skipLinks && replaceTree) && (
                      <option value="replace">{t("Replace")}</option>
                    )}
                  </select>
                )}
              </div>
            )
          })}
          {links.map(({ from, entry }, i) => (
            <div key={"link" + i} className="fb-warning">
              <AlertTriangle />
              <bdi>{child(from, entry.name)}</bdi>
              {t("Skipped")}
            </div>
          ))}
        </div>
        {!!links.length && (
          <p>{t("Selected symbolic links will be skipped. Their targets will not be read.")}</p>
        )}
        {copiesFolders && (
          <label className="inline">
            <input
              type="checkbox"
              checked={skipLinks}
              onChange={(event) => {
                setSkipLinks(event.target.checked)
                if (event.target.checked)
                  setChoices((old) =>
                    old.map((choice, i) =>
                      choice === "replace" && plan[i].replaceTree ? "keepBoth" : choice,
                    ),
                  )
              }}
            />
            {t("Skip symbolic links inside folders. Otherwise, copying stops at the first link.")}
          </label>
        )}
        {conflicts.length > 0 && (
          <>
            <p>{t("Keep Both gives incoming items new names. Skip leaves existing items unchanged.")}</p>
            {replacesTree && !skipLinks && (
              <p className="danger">
                {t("Replace removes the existing item, including everything inside a replaced folder.")}
              </p>
            )}
            {mergesOnReplace && (
              <p className="danger">
                {t("Replace merges matching folders and overwrites matching files. Other files are kept.")}
              </p>
            )}
            {!mergesOnReplace && !replacesTree && conflicts.some((row) => row.replaceable) && (
              <p className="danger">{t("Replace overwrites files with matching names.")}</p>
            )}
            {!mergesOnReplace && conflicts.some((row) => row.mergeable) && (
              <p>{t("Merge keeps other files in the folder and replaces files with the same name.")}</p>
            )}
            {conflicts.some((row) => row.mergeable) && (
              <p>{t("A file and a folder with the same name cannot be merged.")}</p>
            )}
            {conflicts.length > 1 && (
              <label className="inline">
                <input
                  type="checkbox"
                  checked={individual}
                  onChange={(e) => setIndividual(e.target.checked)}
                />
                {t("Choose for each item")}
              </label>
            )}
          </>
        )}
      </div>
      <footer className="fb-buttons">
        <button onClick={close}>{t("Cancel")}</button>
        {conflicts.length === 0 ? (
          <button className="primary" onClick={() => settle("fail")}>
            {t(verb)}
          </button>
        ) : individual ? (
          <button className="primary" onClick={() => submit(choices, skipLinks)}>
            {t("Apply choices")}
          </button>
        ) : (
          <>
            <button className="border" onClick={() => settle("skip")}>
              {t("Skip")}
            </button>
            {replace && !(skipLinks && replacesTree) && (
              <button className="danger border" onClick={() => settle("replace")}>
                {t("Replace")}
              </button>
            )}
            {merge && (
              <button className="border" onClick={() => settle("merge")}>
                {t("Merge")}
              </button>
            )}
            <button className="primary" onClick={() => settle("keepBoth")}>
              {t("Keep Both")}
            </button>
          </>
        )}
      </footer>
    </Modal>
  )
}

type Drop = { index: number; folder: FileLocation }
type PointerDrag = { id: number; x: number; y: number; sources: FileSource[]; moving?: boolean }
type DragLabel = { x: number; y: number; move: boolean; count: number }

function isMove(sources: FileSource[], target: Drop | undefined, copy: boolean) {
  return !copy && !!target?.folder.host && sources[0].from.host === target.folder.host &&
    sources[0].from.sudo === target.folder.sudo
}

export function Files(props: FilesProps) {
  const { host, protocol, hosts, known, identities, active, directories } = props
  const routedHosts = useMemo(
    () =>
      hosts.map((item) => {
        if (item.id !== host || !protocol) return item
        return hostForProtocol(item, protocol)
      }),
    [hosts, host, protocol],
  )
  const targets = useMemo(
    () => fileTargets(routedHosts, known, endpoint, identities),
    [routedHosts, known, identities],
  )
  const latest = useRef(targets)
  const [comparing, compare] = useState(false)
  const [views, setViews] = useState<PaneView[]>([{ host: null }, { host }])
  const [prompt, ask] = useState<Prompt>()
  const [error, setError] = useState("")
  const [checking, setChecking] = useState(false)
  const [expanded, setExpanded] = useState(false)
  const [split, setSplit] = useState(50)
  useLayoutEffect(() => {
    if (active) setSplit(50)
  }, [active])
  const [drop, setDrop] = useState<Drop>()
  const [label, setLabel] = useState<DragLabel>()
  const panes = useRef<HTMLDivElement>(null)
  const drag = useRef<PointerDrag | undefined>(undefined)
  const request = useRef(0)
  const pending = useRef<FileLocation[] | undefined>(undefined)
  const report = useCallback((e: unknown) => setError(String(e)), [])
  const notifyFolder = useRef(props.onFolder)
  notifyFolder.current = props.onFolder
  const viewChanged = useCallback((index: number, view: PaneView) => {
    if (view.folder && !view.folder.sudo) notifyFolder.current?.(index, view.folder.host === (index ? host : null) ? view.folder.path : "")
    setViews((prev) => prev.map((value, i) => (index === i ? view : value)))
  }, [])
  const stopDrag = useCallback(() => {
    drag.current = undefined
    setLabel(undefined)
    setDrop(undefined)
  }, [])
  const abortTransfer = useCallback(() => {
    request.current++
    pending.current = undefined
    ask(undefined)
    setChecking(false)
    stopDrag()
  }, [stopDrag])

  const canConfirm =
    !!prompt &&
    validLocation(prompt.target, targets) &&
    prompt.links.every((link) => validLocation(link.from, targets)) &&
    prompt.plan.every((row) => validLocation(row.source.from, targets))
  useLayoutEffect(() => {
    latest.current = targets
    transfers.invalidate((job) => !validTransfer(job, targets))
    if (
      (prompt && !canConfirm) ||
      pending.current?.some((loc) => !validLocation(loc, targets)) ||
      drag.current?.sources.some((item) => !validLocation(item.from, targets))
    ) {
      abortTransfer()
      if (!views.some((view) => view.folder && !validLocation(view.folder, targets))) report(serverChanged)
    }
  }, [targets, canConfirm, prompt, abortTransfer, report, views])
  useLayoutEffect(() => {
    const stop = (matches: Rejected) => {
      if (
        pending.current?.some(matches) ||
        drag.current?.sources.some((item) => matches(item.from)) ||
        (prompt &&
          (matches(prompt.target) ||
            prompt.links.some((link) => matches(link.from)) ||
            prompt.plan.some((row) => matches(row.source.from))))
      )
        abortTransfer()
    }
    rejectedSessions.add(stop)
    return () => {
      rejectedSessions.delete(stop)
    }
  }, [prompt, abortTransfer])
  useLayoutEffect(
    () => () => {
      request.current++
    },
    [],
  )

  useEffect(() => {
    const escape = (event: KeyboardEvent) => {
      if (event.key === "Escape") stopDrag()
    }
    window.addEventListener("blur", stopDrag)
    window.addEventListener("keydown", escape)
    return () => {
      window.removeEventListener("blur", stopDrag)
      window.removeEventListener("keydown", escape)
    }
  }, [stopDrag])

  const enqueue = useCallback(
    (transfer: Prompt, choices: Collision[], skipLinks = false) => {
      const { plan, target, move, exported, retry } = transfer
      const jobs = transferRequests(plan, target, host, move, choices, exported, skipLinks)
      if (jobs.some((job) => !validTransfer(job, latest.current))) {
        abortTransfer()
        report(serverChanged)
        return
      }
      if (transfer.resume) for (const job of jobs) job.resume = true
      transfers.enqueue(jobs, retry)
      if (exported) setExpanded(true)
      ask(undefined)
    },
    [host, abortTransfer, report],
  )

  const prepare = useCallback(
    async (intent: TransferIntent) => {
      if (pending.current || !active || prompt) return
      const locations = "sources" in intent ? intent.sources.map((item) => item.from) : []
      if (typeof intent.to !== "string") locations.push(intent.to)
      if (locations.some((location) => !validLocation(location, latest.current))) {
        report(serverChanged)
        return
      }
      pending.current = locations
      const seq = ++request.current
      setChecking(true)
      setError("")
      try {
        let sources: FileSource[]
        if ("paths" in intent && intent.paths === "mixed") {
          sources = await call<FileSource[]>("file_sources", {
            paths: [],
            choose: true,
            title: t("Upload files and folders…") + " · " + intent.to.path,
          })
        } else if ("paths" in intent) {
          const paths =
            intent.paths === "paste"
              ? await clipboardFiles()
              : Array.isArray(intent.paths)
                ? intent.paths
                : await choosePaths(intent.paths === "folder" ? "folder" : "file", {
                    title:
                      t(intent.paths === "file" ? "Upload files…" : "Upload folders…") +
                      " · " +
                      intent.to.path,
                  })
          if (seq !== request.current) return
          if (!paths.length) {
            if (intent.paths === "paste") report(t("No files on the clipboard."))
            return
          }
          sources = await call<FileSource[]>("file_sources", { paths })
        } else sources = intent.sources
        if (seq !== request.current || !sources.length) return
        const inaccessible = sources.find((source) => source.entry.unavailable)
        if (inaccessible) throw inaccessible.entry.unavailable
        const links = sources.filter((s) => s.entry.link)
        sources = sources.filter((s) => !s.entry.link)
        if (!sources.length) throw t("Symbolic links cannot be transferred")
        let to: FileLocation
        if (intent.to === "download") {
          const path = await choosePath("folder", { title: t("Download to…") })
          if (!path) return
          to = { host: null, path }
        } else if (intent.to === "export") {
          to = { host: null, path: await createExportFolder() }
        } else to = intent.to
        if (seq !== request.current) return
        const listing = await call<Listing>("browse", { location: to })
        if (seq !== request.current) return
        const target = listedFolder(to, listing)
        const move = "move" in intent && !!intent.move
        if (move) sources = sources.filter((s) => !sameFolder(s.from, target))
        if (!sources.length) return
        const transfer: Prompt = {
          ...planTransfers(
            sources,
            target,
            listing.entries,
            transfers.snapshot().filter((job) => activeTransfer(job) && !job.invalidated),
            move,
            listing.caseSensitive,
          ),
          target,
          move,
          links,
          exported: intent.to === "export" || ("exported" in intent && intent.exported),
          retry: "retry" in intent ? intent.retry : undefined,
          resume: "resume" in intent && intent.resume,
        }
        if (transfer.resume && transfer.conflicts.length) throw t("Resuming requires a new destination file.")
        // A paste or drop can contain local files outside either pane. Always
        // show the resolved paths and destination before sending them.
        if (
          transfer.conflicts.length ||
          "paths" in intent ||
          links.length ||
          (!move && sources.some((s) => s.entry.dir))
        )
          ask(transfer)
        else
          enqueue(
            transfer,
            transfer.plan.map(() => "fail"),
          )
      } catch (e) {
        if (seq === request.current && sessionRejected(e) && typeof intent.to !== "string")
          revokeSession(intent.to)
        if (seq === request.current) report(e)
      } finally {
        if (seq === request.current) {
          pending.current = undefined
          setChecking(false)
        }
      }
    },
    [active, enqueue, prompt, report],
  )

  const destination = useCallback(
    (target: Element | null): Drop | undefined => {
      if (!target || !panes.current?.contains(target) || document.querySelector("dialog[open]")) return
      const pane = target.closest<HTMLElement>("[data-fb-pane]")
      if (!pane) return
      const index = Number(pane.dataset.fbPane)
      const folder = views[index]?.folder
      if (!folder || !validLocation(folder, latest.current)) return
      const destination = dropFolder(target, folder)
      if (destination) return { index, folder: destination }
    },
    [views],
  )
  useEffect(() => {
    if (!active) {
      stopDrag()
      return
    }
    return listenFileDrop(
      (paths, target) => {
        stopDrag()
        const to = destination(target)
        if (to && paths.length) void prepare({ paths, to: to.folder })
      },
      (target) => {
        if (!drag.current) setDrop(destination(target))
      },
    )
  }, [active, prepare, destination, stopDrag])

  const begin = (event: ReactPointerEvent, sources: FileSource[]) => {
    drag.current = { id: event.pointerId, x: event.clientX, y: event.clientY, sources }
  }
  function dragOver(event: ReactPointerEvent<HTMLDivElement>) {
    const d = drag.current
    if (!d || d.id !== event.pointerId || !(event.buttons & 1)) return
    const { clientX: x, clientY: y } = event
    if (!d.moving && Math.hypot(x - d.x, y - d.y) < 5) return
    if (!d.moving) event.currentTarget.setPointerCapture(d.id)
    d.moving = true
    const element = document.elementFromPoint(x, y)
    const target = destination(element)
    const scroll = element?.closest<HTMLElement>(".fb-scroll")
    if (scroll) {
      const { top, bottom } = scroll.getBoundingClientRect()
      if (y > bottom - 24) scroll.scrollTop += 12
      else if (y < top + 40) scroll.scrollTop -= 12
    }
    setDrop(target)
    setLabel({
      x,
      y,
      move: isMove(d.sources, target, event.altKey || event.ctrlKey),
      count: d.sources.length,
    })
  }
  function release(event: ReactPointerEvent<HTMLDivElement>) {
    const d = drag.current
    stopDrag()
    if (!d?.moving || d.id !== event.pointerId) return
    const target = destination(document.elementFromPoint(event.clientX, event.clientY))
    if (!target) return
    const sources = d.sources.filter((source) => !sameFolder(source.from, target.folder))
    if (sources.length)
      void prepare({
        sources,
        to: target.folder,
        move: isMove(sources, target, event.altKey || event.ctrlKey),
      })
  }
  function resize(value: number) {
    const width = panes.current?.clientWidth || 1
    const min = Math.min(50, 24000 / width)
    setSplit(Math.max(min, Math.min(100 - min, value)))
  }
  const peers = views.map((view) =>
    view.folder && validLocation(view.folder, targets) ? view.folder : undefined,
  )
  return (
    <section className="fb-files" aria-label={t("Files")}>
      {comparing && peers[0] && peers[1] && views[0].listing && views[1].listing &&
        <Comparison left={{ folder: peers[0], listing: views[0].listing, title: folderTitle(hosts, peers[0].host) }}
          right={{ folder: peers[1], listing: views[1].listing, title: folderTitle(hosts, peers[1].host) }}
          close={() => compare(false)}
          copy={(sources, to) => { compare(false); void prepare({ sources, to }) }} />}
      <div
        className="fb-panes"
        ref={panes}
        style={{ gridTemplateColumns: `minmax(0,${split}fr) 1px minmax(0,${100 - split}fr)` }}
        onPointerMove={dragOver}
        onPointerUp={release}
        onPointerCancel={stopDrag}
        onPointerLeave={() => {
          if (!drag.current?.moving) stopDrag()
        }}
      >
        {[0, 1].map((index) => (
          <FilePane
            key={index}
            {...props}
            hosts={routedHosts}
            targets={targets}
            abortTransfer={abortTransfer}
            index={index}
            focus={index === arrivalPane(host, views)}
            peer={peers[1 - index]}
            compare={peers[0] && peers[1] && !sameFolder(peers[0], peers[1]) ? () => compare(true) : undefined}
            follow={active && (index === 1 || views[1].host !== host) ? directories?.[host] : undefined}
            viewChanged={viewChanged}
            prepare={prepare}
            begin={begin}
            highlight={drop?.index === index ? drop.folder.path : undefined}
          />
        ))}
        <div
          role="separator"
          className="fb-divider"
          aria-orientation="vertical"
          tabIndex={0}
          title={t("Resize panes")}
          aria-label={t("Resize panes")}
          aria-valuenow={Math.round(split)}
          onPointerDown={(e) => e.currentTarget.setPointerCapture(e.pointerId)}
          onPointerMove={(e) => {
            if (!e.currentTarget.hasPointerCapture(e.pointerId)) return
            const rect = panes.current!.getBoundingClientRect()
            resize(((e.clientX - rect.left) * 100) / rect.width)
          }}
          onKeyDown={(e) => {
            if (e.key === "ArrowLeft" || e.key === "ArrowRight")
              resize(split + (e.key === "ArrowLeft" ? -3 : 3))
            if (e.key === "Home") resize(50)
          }}
          onDoubleClick={() => resize(50)}
        />
      </div>
      {label && drop && (
        <div className="fb-drag-label" style={{ left: label.x + 10, top: label.y + 10 }}>
          {label.move ? <Move /> : <Copy />}
          {t(label.move ? "Move" : "Copy")} ({label.count})<bdi>{drop.folder.path}</bdi>
        </div>
      )}
      {(error || checking) && (
        <div className="fb-banner" role="status">
          {checking ? (
            <>
              <LoaderCircle className="spin" />
              {t("Checking destination…")}
            </>
          ) : (
            <>
              <AlertTriangle className="fb-warning" />
              <span className="grow">{fileError(error)}</span>
            </>
          )}
          <button
            className="icon"
            title={t("Close")}
            aria-label={t("Close")}
            onClick={() => {
              setError("")
              request.current++
              pending.current = undefined
              setChecking(false)
            }}
          >
            <X />
          </button>
        </div>
      )}
      {active && (
        <TransferBar
          hosts={hosts}
          targets={targets}
          expanded={expanded}
          toggle={() => setExpanded((open) => !open)}
          report={report}
          retry={(jobs) => {
            const [first] = jobs
            if (!first) return
            void prepare({
              sources: jobs,
              to: first.to,
              move: first.moveItem,
              retry: jobs.map((job) => job.id),
              resume: first.resume,
              exported: first.exported,
            })
          }}
        />
      )}
      {active && prompt && canConfirm && (
        <TransferPrompt
          prompt={prompt}
          title={folderTitle(hosts, prompt.target.host)}
          close={() => ask(undefined)}
          submit={(choices, skipLinks) => enqueue(prompt, choices, skipLinks)}
        />
      )}
    </section>
  )
}
