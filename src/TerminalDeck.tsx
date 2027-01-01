import { Environment } from "./Environment"
import { useEffect, useRef, useState, type PointerEvent, type ReactNode } from "react"
import { ChevronDown, GripHorizontal, GripVertical, Laptop, Server, X } from "lucide-react"
import { t } from "./api"
import type { Shell } from "./Terminal"
import { draggedRatio, positionPane, splitEdge, splitRatio, type Split, type SplitEdge } from "./sessionModel"

type Gesture = {
  pointer: number
  x: number
  y: number
  pane?: string
  available: number
  moved: boolean
}

type Preview = { pane: string; edge?: SplitEdge } | { ratio: number }

// Keep each xterm mounted in its original slot across layout and focus changes.
export function TerminalDeck({ shells, page, split, update, focus, switchDevice, label, close, children }: {
  shells: Shell[]
  page: string
  split?: Split
  update: (split: Split) => void
  focus: (id: string) => void
  switchDevice: (id: string) => void
  label: (shell: Shell) => string
  close: (id: string) => void
  children: (shell: Shell, shown: boolean) => ReactNode
}) {
  const deck = useRef<HTMLDivElement>(null)
  const gesture = useRef<Gesture | undefined>(undefined)
  const suppressClick = useRef(false)
  const frame = useRef<number | undefined>(undefined)
  const [preview, show] = useState<Preview>()
  const stacked = split?.stacked
  const moving = preview && "pane" in preview ? preview : undefined
  const resizing = preview && "ratio" in preview
  const ratio = resizing ? preview.ratio : split?.ratio ?? 50
  const destination = split && moving?.edge && positionPane(split, moving.pane, moving.edge)
  const extent = destination && (moving?.pane === destination.first ? destination.ratio : 100 - destination.ratio)
  const Grip = stacked ? GripHorizontal : GripVertical
  const resizeHint = stacked
    ? t("Drag to adjust height. Double-click for equal heights.")
    : t("Drag to adjust width. Double-click for equal widths.")

  function cancel() {
    if (frame.current !== undefined) cancelAnimationFrame(frame.current)
    frame.current = undefined
    gesture.current = undefined
    show(undefined)
  }

  useEffect(() => {
    if (!split) return
    const escape = (e: KeyboardEvent) => {
      if (e.key === "Escape" && gesture.current) {
        e.preventDefault()
        e.stopPropagation()
        suppressClick.current = true
        cancel()
      }
    }
    window.addEventListener("keydown", escape, true)
    window.addEventListener("blur", cancel)
    return () => {
      window.removeEventListener("keydown", escape, true)
      window.removeEventListener("blur", cancel)
      cancel()
    }
  }, [split])

  function start(e: PointerEvent<HTMLDivElement>, pane?: string) {
    if (!split || !deck.current || e.button !== 0 || !e.isPrimary) return
    const button = (e.target as Element).closest("button")
    if (button?.classList.contains("icon")) return
    // Keep keyboard input in the shell while the pointer moves a pane or divider.
    e.preventDefault()
    const box = deck.current.getBoundingClientRect()
    const grip = e.currentTarget.getBoundingClientRect()
    const available = stacked ? box.height - grip.height : box.width - grip.width
    suppressClick.current = false
    gesture.current = { pointer: e.pointerId, pane, available, moved: false, x: e.clientX, y: e.clientY }
    // Capture on the device button itself so a short click still opens the picker.
    const target = button ?? e.currentTarget
    target.setPointerCapture(e.pointerId)
    if (!pane) show({ ratio: split.ratio })
  }

  function read(e: PointerEvent): Preview | undefined {
    const drag = gesture.current
    if (!drag || drag.pointer !== e.pointerId || !split || !deck.current) return
    const dx = e.clientX - drag.x
    const dy = e.clientY - drag.y
    if (!drag.pane) return { ratio: draggedRatio(split.ratio, stacked ? dy : dx, drag.available) }
    if (!drag.moved && Math.hypot(dx, dy) < 6) return
    drag.moved = true
    suppressClick.current = true
    const rect = deck.current.getBoundingClientRect()
    return {
      pane: drag.pane,
      edge: splitEdge((e.clientX - rect.left) / rect.width, (e.clientY - rect.top) / rect.height),
    }
  }

  function move(e: PointerEvent) {
    const next = read(e)
    if (!next) return
    // Only the deck previews changes during a drag. Commit to the app on release.
    if (frame.current !== undefined) cancelAnimationFrame(frame.current)
    frame.current = requestAnimationFrame(() => {
      frame.current = undefined
      show(next)
    })
  }

  function finish(e: PointerEvent) {
    if (gesture.current?.pointer !== e.pointerId) return
    const next = read(e)
    cancel()
    if (!next || !split) return
    if ("ratio" in next) update({ ...split, ratio: Math.round(next.ratio * 10) / 10 })
    else if (next.edge) update(positionPane(split, next.pane, next.edge))
  }

  return (
    <div ref={deck} className={"terminalDeck" + (stacked ? " stacked" : "") + (split ? " paired" : "")}
      hidden={!shells.some((s) => s.id === page)}
      onPointerMove={move} onPointerUp={finish}
      onLostPointerCapture={(e) => { if (e.pointerId === gesture.current?.pointer) cancel() }}
      onPointerCancel={(e) => { if (e.pointerId === gesture.current?.pointer) cancel() }}>
      {shells.map((s) => {
        const first = s.id === split?.first
        const shown = s.id === page || first || s.id === split?.second
        const index = first ? 1 : 2
        const title = split && shown ? label(s) : ""
        const Device = s.host ? Server : Laptop
        const activate = () => { if (shown && page !== s.id) focus(s.id) }
        return (
          <div key={s.id} hidden={!shown} className={"terminalSlot" + (s.id === page ? " selected" : "")}
            onPointerDownCapture={activate} onFocusCapture={activate}
            style={split ? { order: first ? 0 : 2, flexGrow: first ? ratio : 100 - ratio } : undefined}>
            {split && shown && (
              <div className="splitLabel" aria-current={s.id === page} data-dragging={moving?.pane === s.id}
                onPointerDown={(e) => start(e, s.id)}>
                <span className="paneHandle" title={t("Drag to an edge to move this terminal")}>
                  <GripVertical aria-hidden />{index}
                </span>
                <button className="paneDevice" aria-haspopup="dialog"
                  aria-label={t("Switch device") + " " + index + " · " + title}
                  title={t("Switch device") + " · " + title}
                  onClick={(e) => { if (!e.detail || !suppressClick.current) switchDevice(s.id) }}>
                  <Device aria-hidden /><bdi>{title}</bdi><Environment id={s.host} /><ChevronDown aria-hidden />
                </button>
                <span className="grow" />
                <button className="icon" title={t("Close Terminal") + " " + index + " · " + title}
                  onClick={() => close(s.id)}>
                  <X />
                </button>
              </div>
            )}
            {children(s, shown)}
          </div>
        )
      })}
      {split && (
        <div className="terminalDivider" role="separator" tabIndex={0} aria-label={t("Resize terminals")} title={resizeHint}
          aria-orientation={stacked ? "horizontal" : "vertical"} aria-valuenow={Math.round(ratio)}
          aria-valuemin={20} aria-valuemax={80} data-resizing={!!resizing}
          onDoubleClick={() => update({ ...split, ratio: 50 })}
          onPointerDown={(e) => start(e)}
          onKeyDown={(e) => {
            const delta = e.key === (stacked ? "ArrowUp" : "ArrowLeft") ? -5 :
              e.key === (stacked ? "ArrowDown" : "ArrowRight") ? 5 : 0
            if (delta) {
              e.preventDefault()
              update({ ...split, ratio: splitRatio(split.ratio + delta) })
            }
          }}>
          <Grip aria-hidden />
          {resizing && <span aria-hidden className="paneRatio">{Math.round(ratio)}% · {100 - Math.round(ratio)}%</span>}
        </div>
      )}
      {destination && extent && (
        <div className="panePreview" data-edge={moving.edge} aria-hidden
          style={destination.stacked ? { height: extent + "%" } : { width: extent + "%" }} />
      )}
    </div>
  )
}
