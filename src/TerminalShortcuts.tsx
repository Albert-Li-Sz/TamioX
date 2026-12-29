import { useEffect, useRef, useState } from "react"
import { CodeXml, Keyboard, Pencil, Plus, RotateCcw, Trash2, X } from "lucide-react"
import { t } from "./api"
import {
  defaultBindings,
  editBindings,
  effectiveBindings,
  keyTrigger,
  triggerLabel,
  parseBinding,
  parseBindings,
  reservedStep,
  shortcutActions,
  validArgument,
  type Binding,
  type BindingPrefix,
} from "./terminalKeyboard"

const prefixLabels: Record<BindingPrefix, string> = {
  performable: "Only when the action can run",
  unconsumed: "Also send the keys to the program",
}
const hints: Record<string, string> = {
  csi: "Enter the part after ESC [.",
  esc: "Enter the part after ESC.",
  text: "Send one line of literal text without pressing Enter.",
  jump_to_prompt: "Requires shell integration. Use a negative number to jump back.",
  scroll_page_fractional: "Use a negative number to scroll up.",
  scroll_page_lines: "Use a negative number to scroll up.",
  set_font_size: "Choose a size from 4 to 60.",
}
function editingAction(action: string, argument: string) {
  if (action === "text") {
    if (argument === "\\x01") return t("Move to start of line")
    if (argument === "\\x05") return t("Move to end of line")
    if (argument === "\\x15") return t("Delete to start of line")
  }
  if (action === "esc") {
    if (argument === "b") return t("Move back one word")
    if (argument === "f") return t("Move forward one word")
  }
}
type Change = (value?: string) => void
const defaults = defaultBindings()
function shortcutSizeError(text: string) {
  // The preference model limits string length, while the native vault
  // checks UTF-8 byte length. Check both before changing any saved binding.
  if (text.length > 131072 || new TextEncoder().encode(text).length > 256 * 1024)
    return t("This shortcut list is too large to save. Remove a few entries or shorten the action values.")
  return ""
}
function shortcutConflict(trigger: string, original: string, existing: Map<string, Binding>) {
  if (!trigger) return ""
  if (trigger.split(">").some(reservedStep)) return t("This shortcut belongs to the main window.")
  for (const [step, binding] of existing) {
    if (step === original || binding.action === "unbind") continue
    if (step === trigger || step.startsWith(trigger + ">") || trigger.startsWith(step + ">")) {
      return (
        t("This conflicts with") + " " + triggerLabel(step) + " · " + t(shortcutActions[binding.action].title)
      )
    }
  }
  return ""
}

function useShortcutDialog() {
  const dialog = useRef<HTMLDialogElement>(null)
  useEffect(() => {
    const node = dialog.current!
    node.showModal()
    return () => node.close()
  }, [])
  return dialog
}

function ShortcutEditor({
  all,
  binding,
  error,
  save,
  close,
}: {
  all: Map<string, Binding>
  binding: Binding
  error: string
  save: (next: Binding) => void
  close: () => void
}) {
  const dialog = useShortcutDialog()
  const capture = useRef<HTMLButtonElement>(null)
  const [draft, setDraft] = useState(binding)
  const [record, setRecord] = useState<"replace" | "append" | undefined>(
    binding.trigger ? undefined : "replace",
  )
  const { trigger, action, argument, prefixes = [] } = draft
  const spec = shortcutActions[action]
  const conflict = shortcutConflict(trigger, binding.trigger, all)
  const valid = validArgument(action, argument)
  useEffect(() => {
    if (record) capture.current?.focus()
  }, [record])
  const heading = binding.trigger ? t("Edit shortcut") : t("Add shortcut")
  return (
    <dialog
      ref={dialog}
      className="termShortcutDialog"
      aria-label={heading}
      onCancel={close}
      onKeyDown={(event) => {
        const modified = event.ctrlKey || event.metaKey || event.altKey
        if (!record || (event.key === "Tab" && !modified)) return
        event.preventDefault()
        event.stopPropagation()
        if (event.key === "Escape" && !modified) {
          setRecord(undefined)
          return
        }
        if (event.repeat) return
        const step = keyTrigger(event.nativeEvent)
        if (!step) return
        setDraft({ ...draft, trigger: record === "append" ? trigger + ">" + step : step })
        setRecord(undefined)
      }}
    >
      <div className="sheetTitle">
        <strong>{heading}</strong>
        <button className="icon" aria-label={t("Close")} onClick={close}>
          <X />
        </button>
      </div>
      <div className="termShortcutBody">
        <div className="termRecord">
          <button
            ref={capture}
            className="border"
            aria-pressed={!!record}
            onBlur={() => setRecord(undefined)}
            onClick={() => setRecord(record ? undefined : "replace")}
          >
            <Keyboard />
            {record ? t("Press a shortcut…") : triggerLabel(trigger) || t("Record shortcut")}
          </button>
          {trigger && trigger.split(">").length < 4 && (
            <button className="settingsButton" disabled={!!record} onClick={() => setRecord("append")}>
              <Plus />
              {t("Add key step")}
            </button>
          )}
        </div>
        {conflict && <small role="alert">{conflict}</small>}
        {error && <small role="alert">{error}</small>}
        <label>
          {t("Terminal action")}
          <select
            value={action}
            onChange={(event) => {
              const name = event.target.value
              setDraft({ ...draft, action: name, argument: shortcutActions[name].initial || "" })
            }}
          >
            {Object.entries(shortcutActions)
              .filter(([name]) => name !== "unbind" || defaults.has(trigger))
              .map(([name, option]) => (
                <option key={name} value={name}>
                  {t(option.title)}
                </option>
              ))}
          </select>
        </label>
        {spec.initial !== undefined && (
          <label>
            {t("Action value")}
            {spec.options ? (
              <select
                value={argument}
                onChange={(event) => setDraft({ ...draft, argument: event.target.value })}
              >
                {Object.entries(spec.options).map(([value, title]) => (
                  <option key={value} value={value}>
                    {t(title)}
                  </option>
                ))}
              </select>
            ) : (
              <input
                value={argument}
                aria-invalid={!valid && !!argument}
                maxLength={1024}
                spellCheck={false}
                onChange={(event) => setDraft({ ...draft, argument: event.target.value })}
              />
            )}
            {hints[action] && <small>{editingAction(action, argument) || t(hints[action])}</small>}
            {!valid && argument && <small role="alert">{t("Enter a valid action value.")}</small>}
          </label>
        )}
        {action !== "unbind" &&
          (Object.keys(prefixLabels) as BindingPrefix[]).map((prefix) => (
            <label key={prefix} className="termCheckbox" title={prefix + ":"}>
              <input
                type="checkbox"
                checked={prefixes.includes(prefix)}
                onChange={(event) =>
                  setDraft({
                    ...draft,
                    prefixes: event.target.checked
                      ? [...prefixes, prefix]
                      : prefixes.filter((item) => item !== prefix),
                  })
                }
              />
              {t(prefixLabels[prefix])}
            </label>
          ))}
      </div>
      <footer>
        <button onClick={close}>{t("Cancel")}</button>
        <button
          className="primary"
          disabled={
            !!record || !trigger || !!conflict || !valid || (action === "unbind" && !defaults.has(trigger))
          }
          onClick={() => save(action === "unbind" ? { trigger, action, argument } : draft)}
        >
          {t("Save")}
        </button>
      </footer>
    </dialog>
  )
}

function ShortcutTextEditor({ value, save, close }: { value: string; save: Change; close: () => void }) {
  const dialog = useShortcutDialog()
  const [text, setText] = useState(value)
  const [sizeError, setSizeError] = useState(() => shortcutSizeError(value))
  const heading = t("Edit shortcuts as text")
  let error = sizeError
  for (const [index, line] of text.split(/\r?\n/).entries()) {
    if (error) break
    if (!line.trim()) continue
    const binding = parseBinding(line)
    if (!binding || binding.trigger.split(">").some(reservedStep)) {
      error = t("Invalid shortcut on line {line}").replace("{line}", String(index + 1))
      if (binding) error += " · " + t("This shortcut belongs to the main window.")
      break
    }
  }
  return (
    <dialog
      ref={dialog}
      className="termShortcutDialog termShortcutText"
      aria-label={heading}
      onCancel={close}
    >
      <div className="sheetTitle">
        <strong>{heading}</strong>
        <button className="icon" aria-label={t("Close")} onClick={close}>
          <X />
        </button>
      </div>
      <div className="termShortcutBody">
        <label>
          {t("Custom shortcuts")}
          <small>{t("Enter one binding per line. Leave the list empty to use the defaults.")}</small>
          <textarea
            spellCheck={false}
            rows={8}
            autoCapitalize="off"
            autoCorrect="off"
            placeholder={"performable:ctrl+c=copy_to_clipboard\nunconsumed:ctrl+l=clear_screen"}
            aria-invalid={!!error}
            value={text}
            onPaste={(event) => {
              const { selectionStart, selectionEnd } = event.currentTarget
              const content = event.clipboardData.getData("text/plain")
              const issue = shortcutSizeError(
                text.slice(0, selectionStart) + content + text.slice(selectionEnd),
              )
              if (issue) {
                event.preventDefault()
                setSizeError(issue)
              }
            }}
            onChange={(event) => {
              const next = event.target.value
              const issue = shortcutSizeError(next)
              setSizeError(issue)
              if (!issue) setText(next)
            }}
          />
        </label>
        {error && <small role="alert">{error}</small>}
        <small>
          <code>performable:</code> {t(prefixLabels.performable)}
          <br />
          <code>unconsumed:</code> {t(prefixLabels.unconsumed)}
        </small>
      </div>
      <footer>
        <button onClick={close}>{t("Cancel")}</button>
        <button
          className="primary"
          disabled={!!error}
          onClick={() => {
            save(text.trim() ? text : undefined)
            close()
          }}
        >
          {t("Save")}
        </button>
      </footer>
    </dialog>
  )
}

export function TerminalShortcuts({ value, change }: { value: string; change: Change }) {
  const bindings = effectiveBindings(value)
  const overrides = parseBindings(value)
  const [editing, setEditing] = useState<Binding>()
  const [editingText, setEditingText] = useState(false)
  const [error, setError] = useState("")
  function replace(previous: string, next?: Binding) {
    const changes = new Map<string, Binding | undefined>()
    if (previous && previous !== next?.trigger) {
      changes.set(
        previous,
        defaults.has(previous) ? { trigger: previous, action: "unbind", argument: "" } : undefined,
      )
    }
    if (next) changes.set(next.trigger, next)
    const updated = editBindings(value, changes)
    const issue = shortcutSizeError(updated)
    setError(issue)
    if (issue) return
    change(updated || undefined)
    setEditing(undefined)
  }
  return (
    <div className="termShortcuts">
      <div className="termRecord">
        <button
          className="settingsButton"
          onClick={() => setEditing({ trigger: "", action: "copy_to_clipboard", argument: "" })}
        >
          <Plus />
          {t("Add shortcut")}
        </button>
        <button
          className="settingsButton"
          onClick={() => {
            setError("")
            setEditingText(true)
          }}
        >
          <CodeXml /> {t("Edit shortcuts as text")}
        </button>
      </div>
      {error && !editing && <small role="alert">{error}</small>}
      {[...bindings.values()].map((binding) => {
        const { trigger, action, argument } = binding
        const label = triggerLabel(trigger)
        const disabled = action === "unbind"
        const displayed = (disabled && defaults.get(trigger)) || binding
        const description = editingAction(displayed.action, displayed.argument)
        const title = description || t(shortcutActions[displayed.action].title)
        return (
          <div key={trigger} className="termShortcutRow">
            <div className="settingsCopy">
              {title}
              {disabled ? (
                <small>{t("Disabled")}</small>
              ) : (
                !description &&
                argument && (
                  <small>
                    {shortcutActions[action].options
                      ? t(shortcutActions[action].options[argument])
                      : argument}
                  </small>
                )
              )}
              {!disabled && !!binding.prefixes?.length && (
                <small>{binding.prefixes.map((prefix) => t(prefixLabels[prefix])).join(" · ")}</small>
              )}
            </div>
            <div className="settingsActions">
              <button
                onClick={() =>
                  setEditing(disabled && defaults.has(trigger) ? defaults.get(trigger) : binding)
                }
                title={t("Edit shortcut") + " · " + label}
                className="termShortcutKey"
              >
                <kbd>{label}</kbd>
                <Pencil />
              </button>
              {overrides.has(trigger) && defaults.has(trigger) && (
                <button
                  className="icon"
                  title={t("Reset shortcut") + " · " + label}
                  aria-label={t("Reset shortcut") + " · " + label}
                  onClick={() => {
                    change(editBindings(value, new Map([[trigger, undefined]])) || undefined)
                  }}
                >
                  <RotateCcw />
                </button>
              )}
              {!disabled && (
                <button
                  className="icon"
                  title={t("Delete shortcut") + " · " + label}
                  aria-label={t("Delete shortcut") + " · " + label}
                  onClick={() => replace(trigger)}
                >
                  <Trash2 />
                </button>
              )}
            </div>
          </div>
        )
      })}
      {editing && (
        <ShortcutEditor
          binding={editing}
          error={error}
          all={bindings}
          save={(next) => replace(editing.trigger, next)}
          close={() => {
            setError("")
            setEditing(undefined)
          }}
        />
      )}
      {editingText && <ShortcutTextEditor value={value} save={change} close={() => setEditingText(false)} />}
    </div>
  )
}
