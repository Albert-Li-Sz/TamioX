import { useState } from "react"
import license from "../LICENSE?raw"
import { call, t } from "./api"
import { Modal } from "./EditorFrame"

export const licenseVersion = "MITNC-1.1"

export function Welcome({ accept }: { accept: () => void }) {
  const [checked, setChecked] = useState(false)
  const [error, setError] = useState("")
  return (
    <Modal wide title={t("Welcome to TamioX")} className="welcome">
      <div className="sheetBody">
        <pre tabIndex={0} aria-label={t("TamioX license")}>
          {license}
        </pre>
        <label>
          <input type="checkbox" checked={checked} onChange={(e) => setChecked(e.target.checked)} />
          {t("I have read and agree to the TamioX license.")}
        </label>
        {error && <p role="alert">{error}</p>}
      </div>
      <footer>
        <button className="border" onClick={() => void call("quit_app").catch((e) => setError(String(e)))}>
          {t("Quit")}
        </button>
        <button
          className="primary"
          disabled={!checked}
          onClick={() => {
            try {
              localStorage.setItem("license-accepted", licenseVersion)
              accept()
            } catch (e) {
              setError(String(e))
            }
          }}
        >
          {t("Continue")}
        </button>
      </footer>
    </Modal>
  )
}
