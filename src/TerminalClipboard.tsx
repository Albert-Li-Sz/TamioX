import { useCallback, useRef, useState } from "react"
import { Clipboard, X } from "lucide-react"
import { t } from "./api"
import { Modal } from "./EditorFrame"
import { clipboardNotice, type ClipboardAnswer } from "./terminalSession"

interface Confirmation {
  kind: "link" | "paste"
  reason: string
  preview: string
  answer: ClipboardAnswer
}

export function useTerminalClipboard(focus: () => void) {
  const [write, setWrite] = useState<{ answer: ClipboardAnswer }>()
  const [notice] = useState(() => clipboardNotice((answer) => setWrite(answer && { answer })))
  const [prompt, setPrompt] = useState<Confirmation>()
  const pending = useRef<ClipboardAnswer | undefined>(undefined)

  const confirm = useCallback((kind: Confirmation["kind"], reason: string, preview: string) => {
    pending.current?.(false)
    return new Promise<boolean>((resolve) => {
      const answer = (approved: boolean) => {
        if (pending.current !== answer) return
        pending.current = undefined
        setPrompt(undefined)
        resolve(approved)
      }
      pending.current = answer
      setPrompt({ kind, reason, preview, answer })
    })
  }, [])
  const cancel = useCallback(() => {
    pending.current?.(false)
    notice.cancel()
  }, [notice])
  return {
    confirmClipboardWrite: notice.request,
    confirmPaste: (reason: string, preview: string) => confirm("paste", reason, preview),
    confirmLink: (url: string) =>
      confirm("link", t("Check the destination before opening this link in your browser."), url),
    cancel,
    prompts: (
      <>
        {write && (
          <div
            role="status"
            className="termClipboard"
            title={t(
              "A program requested clipboard access using OSC 52. Change the default in Mouse & Clipboard.",
            )}
          >
            <Clipboard />
            <span className="grow">{t("Blocked a program from copying to the clipboard")}</span>
            <button
              className="border"
              onClick={() => {
                write.answer(true)
                focus()
              }}
            >
              {t("Allow Once")}
            </button>
            <button
              className="icon"
              aria-label={t("Close")}
              title={t("Close")}
              onClick={() => {
                write.answer(false)
                focus()
              }}
            >
              <X />
            </button>
          </div>
        )}
        {prompt && (
          <Modal
            title={prompt.kind === "link" ? t("Open link?") : t("Paste into terminal?")}
            close={() => prompt.answer(false)}
          >
            <div className="message">
              {prompt.reason}
              <pre dir={prompt.kind === "link" ? "ltr" : "auto"} className="termPastePreview">
                {prompt.preview}
              </pre>
            </div>
            <footer>
              <button onClick={() => prompt.answer(false)}>{t("Cancel")}</button>
              <button className="primary" onClick={() => prompt.answer(true)}>
                {prompt.kind === "link" ? t("Open Link") : t("Paste")}
              </button>
            </footer>
          </Modal>
        )}
      </>
    ),
  }
}
