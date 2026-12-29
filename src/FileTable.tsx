import {
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type Dispatch,
  type KeyboardEvent,
  type MouseEvent,
  type PointerEvent,
  type RefObject,
  type SetStateAction,
} from "react"
import {
  ArrowDown,
  ArrowUp,
  AlertTriangle,
  FileArchive,
  FileAudio,
  FileCode2,
  FileImage,
  FileText,
  FileVideo,
  Folder,
  FolderOpen,
  Link2,
  LoaderCircle,
  SearchX,
} from "lucide-react"
import { language, t } from "./api"
import { CompactName, DragFiles } from "./FileTransfers"
import { fileRowHeight as rowHeight, fileSize, fileTimestamp, nextSelectable } from "./fileTableModel"
import {
  child,
  fileKind,
  selectRows,
  type FileEntry,
  type FileLocation,
  type SortKey,
} from "./fileOperations"

const headerHeight = 28
const minWidths = { name: 120, modified: 90, size: 56, kind: 54 }
const defaultWidths = { name: minWidths.name, modified: 132, size: 70, kind: 68 }
const columns: [SortKey, string][] = [
  ["name", "Name"],
  ["modified", "Date Modified"],
  ["size", "Size"],
  ["kind", "Kind"],
]
const icons = {
  Folder,
  Link: Link2,
  Image: FileImage,
  Archive: FileArchive,
  Video: FileVideo,
  Audio: FileAudio,
  Script: FileCode2,
}
function dateFormats(locale: string) {
  return {
    date: new Intl.DateTimeFormat(locale, { year: "numeric", month: "numeric", day: "numeric" }),
    time: new Intl.DateTimeFormat(locale, { hour: "2-digit", minute: "2-digit", hour12: false }),
    full: new Intl.DateTimeFormat(locale, { dateStyle: "full", timeStyle: "medium" }),
  }
}
const formats = { zh: dateFormats("zh-CN"), en: dateFormats("en") }

type TableProps = {
  list: RefObject<HTMLDivElement | null>
  entries: FileEntry[]
  folder?: FileLocation
  parent?: string | null
  busy: boolean
  filter: string
  sort: SortKey
  ascending: boolean
  sortBy: (key: SortKey) => void
  widths: Partial<Record<SortKey, number>>
  setWidths: Dispatch<SetStateAction<Partial<Record<SortKey, number>>>>
  highlight?: string
  selected: Set<string>
  choose: (selection: Set<string>) => void
  begin: (event: PointerEvent, items: FileEntry[]) => void
  open: (entry?: FileEntry) => void
  menu: (x: number, y: number, item?: FileEntry) => void
  shortcuts: (event: KeyboardEvent) => void
  report: (e: unknown) => void
}

function FileName({ entry, local }: { entry: FileEntry; local: boolean }) {
  const kind = fileKind(entry)
  const Icon = Object.hasOwn(icons, kind) ? icons[kind as keyof typeof icons] : FileText
  const estimated = local && navigator.platform.startsWith("Win")
  return (
    <>
      {entry.unavailable ? (
        <AlertTriangle className="fb-warning" />
      ) : kind === "pdf" ? (
        <span className="fb-pdf">PDF</span>
      ) : (
        <Icon className={entry.dir ? "fb-folder" : ""} />
      )}
      <div className="fb-name-text">
        <CompactName name={entry.name} />
        {entry.unavailable && (
          <small className="fb-warning" title={t(entry.unavailable)}>
            {t(entry.unavailable)}
          </small>
        )}
        {entry.permissions && (
          <small
            title={
              estimated
                ? t(
                    "Estimated from the Windows read-only attribute. Actual access depends on the account and permissions.",
                  )
                : t("Permissions")
            }
          >
            {entry.permissions}
          </small>
        )}
      </div>
    </>
  )
}

function Timestamp({ modified }: { modified: number | null }) {
  const { date, time, full } = formats[language]
  const timestamp = fileTimestamp(modified)
  if (!timestamp) return <span role="gridcell" />
  return (
    <span role="gridcell" className="fb-modified" title={full.format(timestamp)}>
      {date.format(timestamp)}
      <span> {time.format(timestamp)}</span>
    </span>
  )
}

export function FileTable({
  list,
  entries,
  folder,
  parent,
  busy,
  filter,
  sort,
  ascending,
  sortBy,
  widths,
  setWidths,
  highlight,
  selected,
  choose,
  begin,
  open,
  menu,
  shortcuts,
  report,
}: TableProps) {
  const id = useId()
  const [scroll, setScroll] = useState(0)
  const [height, setHeight] = useState(600)
  const [cursor, setCursor] = useState<string>()
  const resize = useRef<{ key: SortKey; x: number; width: number } | undefined>(undefined)
  const anchor = useRef<string | undefined>(undefined)
  const count = entries.length + (parent ? 1 : 0)
  const hasSelectedLink = useMemo(
    () => selected.size > 0 && entries.some((item) => item.link && selected.has(item.name)),
    [entries, selected],
  )
  const start = Math.max(0, Math.floor(scroll / rowHeight) - 6)
  const end = Math.min(count, Math.ceil((scroll + height) / rowHeight) + 6)
  const at = (index: number) => entries[index - (parent ? 1 : 0)]
  const current =
    cursor === ".." && parent
      ? 0
      : cursor && selected.has(cursor)
        ? entries.findIndex((item) => item.name === cursor) + (parent ? 1 : 0)
        : -1
  const layout = columns
    .map(([key]) =>
      key === "name" && !widths.name
        ? `minmax(${minWidths.name}px, 1fr)`
        : widths[key]
          ? widths[key] + "px"
          : `var(--fb-${key}, ${defaultWidths[key]}px)`,
    )
    .join(" ")
  const minimum = columns.reduce((sum, [key]) => sum + (widths[key] ?? minWidths[key]), 0) + 16
  const cells = { gridTemplateColumns: layout }
  useLayoutEffect(() => {
    const element = list.current!
    const observer = new ResizeObserver(() => setHeight(element.clientHeight))
    observer.observe(element)
    return () => observer.disconnect()
  }, [list])
  useLayoutEffect(() => {
    list.current!.scrollTop = 0
    setScroll(0)
    anchor.current = undefined
    setCursor(undefined)
  }, [list, folder?.host, folder?.path, filter])
  // The selection toolbar changes the viewport height. Scroll after layout so
  // End and range selection keep the focused row above the toolbar.
  useLayoutEffect(() => {
    if (current < 0) return
    const element = list.current!
    const top = current * rowHeight
    const bottom = top + rowHeight + headerHeight
    if (top < element.scrollTop) element.scrollTop = top
    else if (bottom > element.clientHeight + element.scrollTop)
      element.scrollTop = bottom - element.clientHeight
  }, [current, list])
  function select(item: FileEntry, toggle: boolean, range: boolean) {
    if (item.unavailable) return selected
    if (!range || !anchor.current) anchor.current = item.name
    setCursor(item.name)
    const next = selectRows(entries, selected, item.name, anchor.current, toggle, range)
    choose(next)
    return next
  }
  function itemsFor(entry: FileEntry, selection = selected) {
    return selection.has(entry.name)
      ? entries.filter((item) => !item.unavailable && selection.has(item.name))
      : [entry]
  }
  function pointer(event: PointerEvent, item: FileEntry) {
    if (busy || item.unavailable || event.button !== 0) return
    list.current?.focus({ preventScroll: true })
    const toggle = event.ctrlKey || event.metaKey
    const next =
      !toggle && !event.shiftKey && selected.has(item.name) ? selected : select(item, toggle, event.shiftKey)
    if (next.has(item.name)) begin(event, itemsFor(item, next))
  }
  function context(event: MouseEvent, item?: FileEntry) {
    event.preventDefault()
    event.stopPropagation()
    if (busy || !folder || item?.unavailable) return
    if (item && !selected.has(item.name)) select(item, false, false)
    else if (!item) choose(new Set())
    menu(event.clientX, event.clientY, item)
  }

  function keyDown(event: KeyboardEvent<HTMLDivElement>) {
    if (event.target !== list.current || busy) return
    const command = event.metaKey || event.ctrlKey
    shortcuts(event)
    if (event.defaultPrevented) return
    const key = event.key
    const element = list.current!
    if (command && key.toLowerCase() === "a") {
      const available = entries.filter((item) => !item.unavailable)
      choose(new Set(available.map((item) => item.name)))
      setCursor(available[0]?.name)
      anchor.current = available[0]?.name
    } else if (key === "Escape") {
      choose(new Set())
      setCursor(undefined)
    } else if (key === "Enter" || (command && key === "ArrowDown")) {
      if (current >= 0) open(at(current))
      else if (selected.size === 1) open(entries.find((item) => selected.has(item.name)))
    } else if (key === "ContextMenu" || (event.shiftKey && key === "F10")) {
      const bounds = element.getBoundingClientRect()
      menu(
        bounds.left + 30,
        Math.min(
          bounds.bottom - 20,
          bounds.top + headerHeight + Math.max(1, current + 1) * rowHeight - scroll,
        ),
        current < 0 ? undefined : at(current),
      )
    } else if (["ArrowDown", "ArrowUp", "Home", "End", "PageDown", "PageUp"].includes(key)) {
      if (!count) return
      const page = Math.max(1, Math.floor((height - headerHeight) / rowHeight))
      const delta = key === "ArrowUp" ? -1 : key === "PageDown" ? page : key === "PageUp" ? -page : 1
      const candidate =
        key === "Home"
          ? 0
          : key === "End"
            ? count - 1
            : current < 0
              ? delta < 0
                ? count - 1
                : Number(!!parent && entries.length > 0)
              : Math.min(count - 1, Math.max(0, current + delta))
      const direction = key === "End" || delta < 0 ? -1 : 1
      const next = nextSelectable(entries, !!parent, candidate, direction)
      if (next < 0) return
      const item = at(next)
      if (item) select(item, command, event.shiftKey)
      else {
        setCursor("..")
        choose(new Set())
      }
    } else return
    event.preventDefault()
    event.stopPropagation()
  }
  return (
    <div
      ref={list}
      role="grid"
      tabIndex={0}
      className="fb-scroll"
      aria-label={folder?.path || t("Files")}
      aria-busy={busy}
      aria-rowcount={count + 1}
      aria-colcount={4}
      aria-multiselectable
      aria-activedescendant={current >= start && current < end ? id + "-" + current : undefined}
      onKeyDown={keyDown}
      onScroll={(e) => setScroll(e.currentTarget.scrollTop)}
      onContextMenu={(event) => context(event)}
      onPointerDown={(event) => {
        if (event.button === 0 && !(event.target as Element).closest('[role="row"],button')) {
          choose(new Set())
          setCursor(undefined)
        }
      }}
    >
      <div className="fb-table" style={{ minWidth: minimum }}>
        <div role="row" aria-rowindex={1} className="fb-columns" style={cells}>
          {columns.map(([key, title]) => (
            <div
              key={key}
              role="columnheader"
              aria-sort={sort === key ? (ascending ? "ascending" : "descending") : "none"}
            >
              <button title={t(title)} onClick={() => sortBy(key)}>
                <span>{t(title)}</span>
                {sort === key && (ascending ? <ArrowUp /> : <ArrowDown />)}
              </button>
              <i
                className="fb-resize"
                onPointerDown={(e) => {
                  e.currentTarget.setPointerCapture(e.pointerId)
                  resize.current = { key, x: e.clientX, width: e.currentTarget.parentElement!.clientWidth }
                }}
                onPointerMove={(e) => {
                  const start = resize.current
                  if (!start || !e.currentTarget.hasPointerCapture(e.pointerId)) return
                  const width = Math.max(minWidths[key], start.width + e.clientX - start.x)
                  setWidths((old) => ({ ...old, [key]: width }))
                }}
                onLostPointerCapture={() => {
                  resize.current = undefined
                }}
                onDoubleClick={() => setWidths((old) => ({ ...old, [key]: undefined }))}
              />
            </div>
          ))}
        </div>
        <div className="fb-body" style={{ height: count * rowHeight }}>
          {Array.from({ length: Math.max(0, end - start) }, (_, offset) => {
            const index = start + offset
            const item = at(index)
            const style = { ...cells, top: index * rowHeight, height: rowHeight }
            const common = { id: id + "-" + index, "aria-rowindex": index + 2, role: "row", style }
            if (!item)
              return (
                <div
                  key=".."
                  {...common}
                  className="fb-row"
                  aria-selected={cursor === ".."}
                  data-fb-folder={parent}
                  data-hover={highlight === parent}
                  onClick={() => {
                    choose(new Set())
                    setCursor("..")
                    list.current?.focus()
                  }}
                  onDoubleClick={() => {
                    if (!busy) open()
                  }}
                >
                  <span role="gridcell" className="fb-name" title={t("Up")}>
                    <Folder className="fb-folder" />
                    ..
                  </span>
                </div>
              )
            const path =
              item.dir && !item.unavailable && !item.link && folder ? child(folder, item.name) : undefined
            const kind = fileKind(item)
            const size = item.unavailable ? "" : item.dir ? "- -" : fileSize(item.size)
            const type = item.unavailable
              ? t("Unavailable")
              : kind === "File" || Object.hasOwn(icons, kind)
                ? t(kind)
                : kind
            return (
              <div
                key={item.name}
                {...common}
                className="fb-row"
                aria-selected={!item.unavailable && selected.has(item.name)}
                aria-disabled={!!item.unavailable}
                title={item.unavailable && t(item.unavailable)}
                data-fb-folder={path}
                data-hover={!!path && highlight === path}
                onPointerDown={(e) => pointer(e, item)}
                onClick={(e) => {
                  if (!busy && !e.metaKey && !e.ctrlKey && !e.shiftKey) select(item, false, false)
                }}
                onDoubleClick={() => {
                  if (!busy && !item.unavailable) open(item)
                }}
                onContextMenu={(e) => context(e, item)}
              >
                <div role="gridcell" className="fb-name">
                  <FileName entry={item} local={folder?.host === null} />
                  {folder?.host === null &&
                    !item.link &&
                    !item.unavailable &&
                    !busy &&
                    !(selected.has(item.name) && hasSelectedLink) && (
                      <DragFiles
                        report={report}
                        paths={() => itemsFor(item).map((e) => child(folder, e.name))}
                      />
                    )}
                </div>
                <Timestamp modified={item.modified} />
                <span role="gridcell" className="fb-size" title={size}>
                  {size}
                </span>
                <span role="gridcell" title={type}>
                  {type}
                </span>
              </div>
            )
          })}
        </div>
        {!entries.length && (
          <div className="fb-empty">
            {busy ? (
              <LoaderCircle className="spin" />
            ) : !folder ? (
              <AlertTriangle />
            ) : filter ? (
              <SearchX />
            ) : (
              <FolderOpen />
            )}
            {t(
              busy
                ? "Loading…"
                : !folder
                  ? "Could not read this folder."
                  : filter
                    ? "No matches"
                    : "Empty folder",
            )}
          </div>
        )}
      </div>
    </div>
  )
}
