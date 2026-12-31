import { useEffect, useId, useState, type ReactNode } from "react"
import { Check, ChevronDown, Copy, Eye, EyeOff } from "lucide-react"
import { t, writeClipboard } from "./api"
import { SlidingSegments } from "./SlidingSegments"

export function Choices<T extends string>({
  label,
  options,
  selected,
  select,
}: {
  label: string
  options: readonly (readonly [T, string])[]
  selected: T
  select: (value: T) => void
}) {
  return (
    <SlidingSegments role="group" aria-label={t(label)}>
      {options.map(([value, name]) => (
        <button
          key={value}
          type="button"
          className={selected === value ? "active" : ""}
          aria-pressed={selected === value}
          onClick={() => select(value)}
        >
          {t(name)}
        </button>
      ))}
    </SlidingSegments>
  )
}

export function GroupField({
  items,
  value,
  placeholder = "Default",
}: {
  items: { group: string }[]
  value?: string
  placeholder?: string
}) {
  const id = useId()
  const [group, setGroup] = useState(value ?? "")
  const groups = [...new Set(items.map((s) => s.group).filter(Boolean))].sort((a, b) => a.localeCompare(b))
  return (
    <div className="editorControl">
      <label htmlFor={id}>{t("Group")}</label>
      <div className="editorLine">
        <input
          className="grow"
          id={id}
          name="group"
          placeholder={t(placeholder)}
          value={group}
          onChange={(e) => setGroup(e.target.value)}
        />
        {groups.length > 0 && (
          <span className="editorGroupMenu border">
            <ChevronDown aria-hidden="true" />
            <select
              value=""
              title={t("Existing Groups")}
              aria-label={t("Existing Groups")}
              onChange={(e) => setGroup(e.target.value)}
            >
              <option value="" disabled>
                {t("Existing Groups")}
              </option>
              {groups.map((name) => (
                <option value={name} key={name}>
                  {name}
                </option>
              ))}
            </select>
          </span>
        )}
      </div>
    </div>
  )
}

export function CopyButton({ value, label = "Copy" }: { value: string; label?: string }) {
  const [status, setStatus] = useState("")
  useEffect(() => {
    if (!status) return
    const timer = setTimeout(() => setStatus(""), 2350)
    return () => clearTimeout(timer)
  }, [status])
  useEffect(() => setStatus(""), [value])
  return (
    <button
      className="border"
      type="button"
      disabled={!value}
      aria-live="polite"
      onClick={async () => {
        try {
          await writeClipboard(value)
          setStatus("Copied")
        } catch {
          setStatus("Copy failed")
        }
      }}
    >
      {status === "Copied" ? <Check /> : <Copy />}
      {t(status || label)}
    </button>
  )
}

export function SecretField({
  passphrase = false,
  retain = false,
  optional = false,
}: {
  passphrase?: boolean
  retain?: boolean
  optional?: boolean
}) {
  const [visible, setVisible] = useState(false)
  const id = useId()
  const label = t(passphrase ? "Passphrase" : "Password")
  const toggle = t(visible ? "Hide" : "Show")
  return (
    <div className="editorControl">
      <label htmlFor={id}>{label}</label>
      <div className="editorLine">
        <input
          id={id}
          type={visible ? "text" : "password"}
          autoComplete="new-password"
          autoCapitalize="none"
          spellCheck={false}
          required={!passphrase && !retain && !optional}
          className="grow"
          name={passphrase ? "passphrase" : "value"}
          placeholder={t(retain ? "Leave blank to keep" : passphrase || optional ? "Optional" : "Required")}
        />
        <button
          className="icon"
          type="button"
          title={toggle}
          aria-label={toggle}
          aria-pressed={visible}
          onClick={() => setVisible(!visible)}
        >
          {visible ? <EyeOff /> : <Eye />}
        </button>
      </div>
    </div>
  )
}

export type PromptOptions = {
  title: string
  body: ReactNode
  action: string
  cancel?: string
  destructive?: boolean
  info?: boolean
  checkbox?: string
}

export function useEditorAction() {
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState("")
  const [prompt, setPrompt] = useState<PromptOptions & { resolve: (yes: boolean) => void }>()
  function ask(options: PromptOptions) {
    return new Promise<boolean>((resolve) => setPrompt({ ...options, resolve }))
  }
  function reply(yes: boolean) {
    prompt?.resolve(yes)
    setPrompt(undefined)
  }
  async function run(task: () => Promise<void>) {
    if (busy || prompt) return
    setError("")
    setBusy(true)
    try {
      await task()
    } catch (e) {
      setError(t(String(e)))
    } finally {
      setBusy(false)
    }
  }
  return { busy, error, prompt, ask, reply, run }
}
export type EditorAction = ReturnType<typeof useEditorAction>

export function readText(data: FormData, key: string) {
  return String(data.get(key) ?? "").trim()
}

export function CommentField({ value, compact = false }: { value?: string; compact?: boolean }) {
  return (
    <label>
      {t("Comment")}
      <textarea
        className="editorNote"
        rows={compact && !/[\r\n]/.test(value ?? "") ? 1 : 2}
        name="comment"
        defaultValue={value}
        placeholder={t("Optional")}
      />
    </label>
  )
}

export function multiline(data: FormData, key: "code" | "comment", saved?: string) {
  const value = String(data.get(key) ?? "")
  // A textarea normalizes line endings even when the user edits an unrelated field.
  return saved && saved.replace(/\r\n?/g, "\n") === value ? saved : value
}
