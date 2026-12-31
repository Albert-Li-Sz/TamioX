import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react"
import { createPortal } from "react-dom"
import { Check } from "lucide-react"
import { t } from "./api"
import { Modal } from "./EditorFrame"
import type { FileEntry, FileLocation } from "./fileOperations"
import { validItemName } from "./fileTableModel"

export type MenuPosition = { x: number; y: number; item?: FileEntry; context?: boolean }
export type FileAction = {
  label: string
  icon: ReactNode
  run: () => void
  disabled?: boolean
  checked?: boolean
  danger?: boolean
  divider?: boolean
}

export function FileMenu({
  position,
  actions,
  close,
}: {
  position: MenuPosition
  actions: FileAction[]
  close: () => void
}) {
  const ref = useRef<HTMLDivElement>(null)
  const items = () => Array.from(ref.current!.querySelectorAll<HTMLButtonElement>("button:enabled"))
  useLayoutEffect(() => {
    const node = ref.current!
    const box = node.getBoundingClientRect()
    const left = position.context ? position.x : position.x - box.width
    node.style.left = Math.max(6, Math.min(left, window.innerWidth - box.width - 6)) + "px"
    node.style.top = Math.max(6, Math.min(position.y, window.innerHeight - box.height - 6)) + "px"
    items()[0]?.focus({ preventScroll: true })
  }, [position])
  useEffect(() => {
    const dismiss = (e: Event) => {
      if (!ref.current?.contains(e.target as Node)) close()
    }
    document.addEventListener("pointerdown", dismiss, true)
    window.addEventListener("blur", close)
    window.addEventListener("resize", close)
    return () => {
      document.removeEventListener("pointerdown", dismiss, true)
      window.removeEventListener("blur", close)
      window.removeEventListener("resize", close)
    }
  }, [close])
  return createPortal(
    <div
      className="fb-menu"
      ref={ref}
      role="menu"
      aria-label={t("Actions")}
      onKeyDown={(e) => {
        if (e.key === "Escape" || e.key === "Tab") close()
        else if (["ArrowDown", "ArrowUp", "Home", "End"].includes(e.key)) {
          const buttons = items()
          const index = buttons.indexOf(document.activeElement as HTMLButtonElement)
          const delta = e.key === "ArrowDown" ? 1 : -1
          const next =
            e.key === "Home"
              ? 0
              : e.key === "End"
                ? buttons.length - 1
                : (index + delta + buttons.length) % buttons.length
          buttons[next]?.focus()
        } else return
        e.preventDefault()
        e.stopPropagation()
      }}
    >
      {actions.map(({ icon, label, run, disabled, checked, danger, divider }) => (
        <div key={label} className={divider ? "fb-rule" : undefined}>
          <button
            role={checked === undefined ? "menuitem" : "menuitemcheckbox"}
            aria-checked={checked}
            disabled={disabled}
            className={danger ? "danger" : undefined}
            onClick={() => {
              close()
              run()
            }}
          >
            {icon}
            <span>{label}</span>
            {checked && <Check />}
          </button>
        </div>
      ))}
    </div>,
    document.body,
  )
}

export type FileEdit = {
  action: "mkdir" | "remove" | "rename" | "go"
  folder: FileLocation
  names: string[]
}

export function EditFiles({
  edit,
  title,
  submit,
  close,
}: {
  edit: FileEdit
  title: string
  submit: (value: string) => void
  close: () => void
}) {
  const { action, folder, names } = edit
  const label =
    action === "mkdir"
      ? "New Folder"
      : action === "rename"
        ? "Rename"
        : action === "go"
          ? "Go to folder"
          : folder.host
            ? "Delete"
            : "Move to Trash"
  const [name, setName] = useState(
    action === "mkdir" ? t("untitled folder") : action === "go" ? folder.path : names[0],
  )
  const remove = action === "remove"
  // Leave an existing Unix filename intact if its spaces were intentional.
  const value = remove || (action === "rename" && name === names[0]) ? name : name.trim()
  const invalid =
    !remove &&
    (action === "go"
      ? !value
      : !validItemName(value, folder.host === null, navigator.platform.startsWith("Win")))
  return (
    <Modal title={t(label)} close={close}>
      <form
        onSubmit={(event) => {
          event.preventDefault()
          if (!invalid) submit(value)
        }}
      >
        <div className="sheetBody fb-question">
          {remove ? (
            <>
              <p>{t(folder.host ? "Permanently delete these items?" : "Move these items to the Trash?")}</p>
              <div className="fb-target">
                <bdi>
                  {title} · {folder.path}
                </bdi>
              </div>
              <div className="fb-review">
                {names.map((item) => (
                  <div key={item}>
                    <bdi>{item}</bdi>
                  </div>
                ))}
              </div>
              <p className={folder.host ? "danger" : ""}>
                {t(
                  folder.host
                    ? "Deleting remote files and folders cannot be undone."
                    : "You can restore these items from the Trash.",
                )}
              </p>
            </>
          ) : (
            <>
              <input
                aria-label={t(action === "go" ? "Path" : "Name")}
                spellCheck={false}
                autoComplete="off"
                required
                value={name}
                onFocus={(e) => {
                  const dot = action === "rename" ? name.lastIndexOf(".") : -1
                  e.target.setSelectionRange(0, dot > 0 ? dot : name.length)
                }}
                onChange={(e) => setName(e.currentTarget.value)}
              />
              {invalid && name?.length > 0 && <small className="danger">{t("Enter a valid name.")}</small>}
            </>
          )}
        </div>
        <footer>
          <button type="button" className="border" onClick={close}>
            {t("Cancel")}
          </button>
          <button className={remove ? "primary destructive" : "primary"} disabled={invalid}>
            {t(action === "go" ? "Go" : label)}
          </button>
        </footer>
      </form>
    </Modal>
  )
}
