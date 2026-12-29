import { useEffect, useRef, useState } from "react"
import { Eye, EyeOff } from "lucide-react"
import { t } from "./api"
import "./sync.css"

// Match Rust's count of Unicode scalar values and keep spaces in existing passphrases.
export function takePassphrase(form: HTMLFormElement) {
  const input = form.elements.namedItem("passphrase") as HTMLInputElement
  const repeat = form.elements.namedItem("confirmPassphrase") as HTMLInputElement | null
  const passphrase = input.value
  if (Array.from(passphrase).length < 12) {
    input.focus()
    throw new Error("Use at least 12 characters.")
  }
  if (repeat && repeat.value !== passphrase) {
    repeat.select()
    throw new Error("The passphrases do not match.")
  }
  input.value = ""
  if (repeat) repeat.value = ""
  return passphrase
}

type PassphraseProps = {
  create: boolean
  disabled: boolean
  generate?: () => Promise<string | undefined>
}

export function PassphraseFields({ create, disabled, generate }: PassphraseProps) {
  const input = useRef<HTMLInputElement>(null)
  const repeat = useRef<HTMLInputElement>(null)
  const [visible, setVisible] = useState(false)
  useEffect(() => {
    if (!visible) return
    if (disabled) return setVisible(false)
    const hide = () => setVisible(false)
    const timer = window.setTimeout(hide, 30000)
    window.addEventListener("blur", hide)
    document.addEventListener("visibilitychange", hide)
    return () => {
      clearTimeout(timer)
      window.removeEventListener("blur", hide)
      document.removeEventListener("visibilitychange", hide)
    }
  }, [visible, disabled])

  async function fill() {
    const value = await generate?.()
    if (!value || !input.current || !repeat.current) return
    input.current.value = repeat.current.value = value
    setVisible(false)
  }

  const label = t(create ? "New passphrase" : "Passphrase")
  const toggle = t(visible ? "Hide passphrase" : "Show passphrase")
  return (
    <fieldset disabled={disabled} className="syncFields">
      <div className="field">
        <span>{label}</span>
        <div className="inline">
          <input
            ref={input}
            name="passphrase"
            required
            className="grow"
            aria-label={label}
            type={visible ? "text" : "password"}
            autoComplete={create ? "new-password" : "off"}
            autoCapitalize="none"
            spellCheck={false}
            placeholder={t("Use at least 12 characters.")}
          />
          <button
            type="button"
            className="icon"
            title={toggle}
            aria-label={toggle}
            onClick={() => setVisible(!visible)}
          >
            {visible ? <EyeOff /> : <Eye />}
          </button>
          {create && generate && (
            <button type="button" className="border" onClick={fill}>
              {t("Generate")}
            </button>
          )}
        </div>
      </div>
      {create && (
        <label>
          {t("Confirm passphrase")}
          <input
            ref={repeat}
            name="confirmPassphrase"
            type="password"
            required
            autoComplete="new-password"
            autoCapitalize="none"
            spellCheck={false}
          />
        </label>
      )}
    </fieldset>
  )
}
