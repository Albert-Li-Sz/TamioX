import { useEffect, useLayoutEffect, useRef, useState, type MouseEvent, type ReactNode } from "react"
import { LoaderCircle, X } from "lucide-react"
import { t } from "./api"
import type { EditorAction } from "./EditorControls"
import { serverSnapshot } from "./serverEditorModel"
import "./Editor.css"

// React tree order can differ from the top layer when one sheet opens over another.
const dialogs: HTMLDialogElement[] = []
export function topDialog() {
  return [...dialogs].reverse().find((el) => el.open && el.isConnected)
}

// The browser sends backdrop clicks to the dialog itself, just like clicks on its padding.
function onBackdrop(event: MouseEvent<HTMLDialogElement>) {
  if (event.target !== event.currentTarget) return false
  const { left, top, right, bottom } = event.currentTarget.getBoundingClientRect()
  return event.clientX < left || event.clientX >= right || event.clientY < top || event.clientY >= bottom
}

export function Modal({
  title,
  children,
  close,
  dismissOnBackdrop = false,
  wide = false,
  focusFirst = true,
  subtitle,
  className = "",
}: {
  title: string
  children: ReactNode
  close?: () => void
  dismissOnBackdrop?: boolean
  wide?: boolean
  focusFirst?: boolean
  subtitle?: string
  className?: string
}) {
  const ref = useRef<HTMLDialogElement>(null)
  const startedOutside = useRef(false)
  useEffect(() => {
    const el = ref.current!
    el.showModal()
    dialogs.push(el)
    if (focusFirst) el.querySelector<HTMLInputElement>("input:not([type=hidden]),textarea")?.focus()
    else el.querySelector<HTMLFormElement>("form")?.focus({ preventScroll: true })
    return () => {
      const i = dialogs.indexOf(el)
      if (i >= 0) dialogs.splice(i, 1)
      el.close()
    }
  }, [])
  return (
    <dialog
      ref={ref}
      className={((wide ? "sheet " : "prompt ") + className).trim()}
      aria-label={title}
      onPointerDownCapture={(e) => {
        startedOutside.current = dismissOnBackdrop && e.isPrimary && e.button === 0 && onBackdrop(e)
      }}
      onPointerCancel={() => { startedOutside.current = false }}
      onClick={(e) => {
        const dismiss = startedOutside.current && dismissOnBackdrop && onBackdrop(e)
        startedOutside.current = false
        if (dismiss) close?.()
      }}
      onCancel={(e) => {
        e.preventDefault()
        close?.()
      }}
    >
      <div className="sheetTitle">
        <div>
          <strong>{title}</strong>
          {subtitle && <small>{subtitle}</small>}
        </div>
        <button type="button" aria-label={t("Close")} className="icon" disabled={!close} onClick={close}>
          <X />
        </button>
      </div>
      {children}
    </dialog>
  )
}

function Prompt({ action }: { action: EditorAction }) {
  const [checked, setChecked] = useState(false)
  const { prompt, reply } = action
  if (!prompt) return null
  return (
    <Modal className="editorConfirm" title={prompt.title} close={() => reply(false)}>
      <div className="sheetBody">
        {prompt.body}
        {prompt.checkbox && (
          <label className="editorCheck">
            <input type="checkbox" checked={checked} onChange={(e) => setChecked(e.target.checked)} />
            {prompt.checkbox}
          </label>
        )}
      </div>
      <footer>
        {!prompt.info && (
          <button type="button" className="border" onClick={() => reply(false)}>
            {prompt.cancel ?? t("Cancel")}
          </button>
        )}
        <button
          type="button"
          className={prompt.destructive ? "primary destructive" : "primary"}
          disabled={!!prompt.checkbox && !checked}
          onClick={() => reply(true)}
        >
          {prompt.action}
        </button>
      </footer>
    </Modal>
  )
}

export function EditorFrame({
  action,
  title,
  subtitle,
  close,
  submit,
  children,
  footer,
  embedded = false,
  confirmClose = false,
  changed,
  submitting,
  server,
  serverDraft,
  cancelSubmit,
}: {
  action: EditorAction
  title: string
  subtitle?: string
  close: () => void
  submit: (data: FormData, intent: string) => Promise<void>
  children: ReactNode
  footer: ReactNode
  embedded?: boolean
  confirmClose?: boolean
  changed?: () => void
  submitting?: string
  server?: "new" | "edit"
  serverDraft?: string
  cancelSubmit?: () => Promise<boolean>
}) {
  const { busy, error, ask, run } = action
  const [dirty, setDirty] = useState(false)
  const formRef = useRef<HTMLFormElement>(null)
  const initial = useRef("")
  const submitted = useRef("")
  const [cancelling, setCancelling] = useState(false)
  const [cancelError, setCancelError] = useState("")
  const canClose = !cancelling && (!busy || !!cancelSubmit)
  useLayoutEffect(() => {
    if (server) initial.current = serverSnapshot(new FormData(formRef.current!), serverDraft)
  }, [server])
  function markChanged() {
    if (!server) setDirty(true)
    changed?.()
  }
  async function requestClose() {
    if (!canClose || action.prompt) return
    // Disabled fieldsets do not participate in FormData. Use the exact draft
    // that was submitted when closing during an outstanding verification.
    const modified = server
      ? initial.current !== (busy ? submitted.current : serverSnapshot(new FormData(formRef.current!), serverDraft))
      : dirty
    if (busy && cancelSubmit) {
      setCancelling(true)
      setCancelError("")
      try {
        if (!(await cancelSubmit())) return
      } catch (error) {
        setCancelError(t(String(error)))
        return
      } finally {
        setCancelling(false)
      }
    }
    if (
      !confirmClose ||
      !modified ||
      (await ask({
        title: t(server === "new" ? "Discard this new server?" : "Discard your changes?"),
        body: t("Your unsaved changes will be lost."),
        action: t("Discard"),
        destructive: true,
      }))
    )
      close()
  }
  const form = (
    <form
      ref={formRef}
      tabIndex={server === "edit" ? -1 : undefined}
      className={"editorForm" + (embedded ? " editorEmbedded" : "")}
      autoComplete="off"
      aria-label={title}
      aria-busy={busy}
      onInput={markChanged}
      onPaste={markChanged}
      onChange={markChanged}
      onClick={(e) => {
        if ((e.target as Element).closest(".segments button:not(.active)")) markChanged()
      }}
      onSubmit={(e) => {
        e.preventDefault()
        if (busy || cancelling) return
        setCancelError("")
        const data = new FormData(e.currentTarget)
        if (server) submitted.current = serverSnapshot(data, serverDraft)
        const intent = (e.nativeEvent as SubmitEvent).submitter?.getAttribute("value") ?? ""
        void run(() => submit(data, intent))
      }}
      onKeyDown={(e) => {
        if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "s") {
          e.preventDefault()
          e.stopPropagation()
          if (!busy) e.currentTarget.requestSubmit()
        }
      }}
    >
      <div className="sheetBody">
        <fieldset className="editorFields" disabled={busy}>
          {children}
        </fieldset>
      </div>
      {(error || cancelError) && (
        <p className="error" role="alert">
          {cancelError || error}
        </p>
      )}
      <footer>
        {busy && (
          <span className="editorLine" role="status">
            <LoaderCircle className="editorSpinner" />
            {submitting}
          </span>
        )}
        {!embedded && (
          <button type="button" className="border" disabled={!canClose} onClick={requestClose}>
            {t("Cancel")}
          </button>
        )}
        <span className="grow" />
        {footer}
      </footer>
    </form>
  )
  return (
    <>
      {embedded ? (
        form
      ) : (
        <Modal
          title={title}
          subtitle={subtitle}
          wide
          className="editorSheet"
          focusFirst={server !== "edit"}
          close={canClose ? requestClose : undefined}
        >
          {form}
        </Modal>
      )}
      {action.prompt && <Prompt key={action.prompt.title} action={action} />}
    </>
  )
}
