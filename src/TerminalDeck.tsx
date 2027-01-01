import type { ReactNode } from "react"
import { X } from "lucide-react"
import { t } from "./api"
import type { Shell } from "./Terminal"
import { splitRatio, type Split } from "./sessionModel"

// Keep each xterm mounted in its original slot across layout and focus changes.
export function TerminalDeck({ shells, page, split, update, focus, label, close, children }: {
  shells: Shell[]
  page: string
  split?: Split
  update: (split: Split) => void
  focus: (id: string) => void
  label: (shell: Shell) => string
  close: (id: string) => void
  children: (shell: Shell, shown: boolean) => ReactNode
}) {
  const stacked = split?.stacked
  return (
    <div className={"terminalDeck" + (stacked ? " stacked" : "") + (split ? " paired" : "")}
      hidden={!shells.some((s) => s.id === page)}>
      {shells.map((s) => {
        const first = s.id === split?.first
        const shown = s.id === page || first || s.id === split?.second
        const activate = () => { if (shown && page !== s.id) focus(s.id) }
        return (
          <div key={s.id} hidden={!shown} className={"terminalSlot" + (s.id === page ? " selected" : "")}
            onPointerDownCapture={activate} onFocusCapture={activate}
            style={split ? { order: first ? 0 : 2, flexGrow: first ? split.ratio : 100 - split.ratio } : undefined}>
            {split && shown && (
              <div className="splitLabel">
                <span>{first ? 1 : 2}</span>
                <bdi className="grow" title={label(s)}>{label(s)}</bdi>
                <button className="icon" title={t("Close")} onClick={() => close(s.id)}><X /></button>
              </div>
            )}
            {children(s, shown)}
          </div>
        )
      })}
      {split && (
        <div className="terminalDivider" role="separator" tabIndex={0} aria-label={t("Resize panes")}
          aria-orientation={stacked ? "horizontal" : "vertical"} aria-valuenow={split.ratio}
          aria-valuemin={20} aria-valuemax={80}
          onDoubleClick={() => update({ ...split, ratio: 50 })}
          onPointerDown={(e) => e.currentTarget.setPointerCapture(e.pointerId)}
          onPointerMove={(e) => {
            if (!e.currentTarget.hasPointerCapture(e.pointerId)) return
            const box = e.currentTarget.parentElement!.getBoundingClientRect()
            const offset = stacked ? (e.clientY - box.top) / box.height : (e.clientX - box.left) / box.width
            update({ ...split, ratio: splitRatio(100 * offset) })
          }}
          onKeyDown={(e) => {
            const delta = e.key === (stacked ? "ArrowUp" : "ArrowLeft") ? -5 :
              e.key === (stacked ? "ArrowDown" : "ArrowRight") ? 5 : 0
            if (delta) {
              e.preventDefault()
              update({ ...split, ratio: splitRatio(split.ratio + delta) })
            }
          }}
        />
      )}
    </div>
  )
}
