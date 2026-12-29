import { useEffect, useRef, useState, type ReactNode } from "react"
import { LoaderCircle, X } from "lucide-react"
import { t } from "./api"
import type { EditorAction } from "./EditorControls"
import "./Editor.css"

// React tree order can differ from the top layer when one sheet opens over another.
const dialogs: HTMLDialogElement[] = []
export function topDialog() {
  return [...dialogs].reverse().find((el) => el.open && el.isConnected)
}

export function Modal({
  title,
  children,
  close,
  wide = false,
  subtitle,
  className = "",
}: {
  title: string
  children: ReactNode
  close?: () => void
  wide?: boolean
  subtitle?: string
  className?: string
}) {
  const ref = useRef<HTMLDialogElement>(null)
  useEffect(() => {
    const el = ref.current!
    el.showModal()
    dialogs.push(el)
    el.querySelector<HTMLInputElement>("input:not([type=hidden]),textarea")?.focus()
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
}) {
  const { busy, error, ask, run } = action
  const [dirty, setDirty] = useState(false)
  function markChanged() {
    setDirty(true)
    changed?.()
  }
  async function requestClose() {
    if (
      !confirmClose ||
      !dirty ||
      (await ask({
        title: t("Discard your changes?"),
        body: t("Your unsaved changes will be lost."),
        action: t("Discard"),
        destructive: true,
      }))
    )
      close()
  }
  const form = (
    <form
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
        if (busy) return
        const data = new FormData(e.currentTarget)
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
      {error && (
        <p className="error" role="alert">
          {error}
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
          <button type="button" className="border" disabled={busy} onClick={requestClose}>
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
          close={busy ? undefined : requestClose}
        >
          {form}
        </Modal>
      )}
      {action.prompt && <Prompt key={action.prompt.title} action={action} />}
    </>
  )
}
