import { useCallback, useState } from "react"
import { ClipboardCopy, X } from "lucide-react"
import { call, desktop, t } from "./api"
import { Modal } from "./EditorFrame"
import { SnippetIcon } from "./SnippetIcon"
import {
  clipboardConfirmations,
  clipboardNotice,
  type ClipboardAnswer,
  type ClipboardPrompt,
} from "./terminalSession"

export function useTerminalClipboard(focus: () => void, notify: (reason: string) => void) {
  const [write, setWrite] = useState<{ answer: ClipboardAnswer }>()
  const [notice] = useState(() => clipboardNotice((answer) => setWrite(answer && { answer })))
  const [prompt, setPrompt] = useState<ClipboardPrompt>()
  const [questions] = useState(() => {
    if (!desktop || !navigator.platform.startsWith("Mac")) return clipboardConfirmations(setPrompt)
    return clipboardConfirmations(setPrompt, {
      open: (id, reason, preview) =>
        call<boolean>("native_alert", {
          alert: {
            title: t("Paste text that could run commands?"),
            body: reason,
            label: t("Paste"),
            cancel: t("Cancel"),
            paste: { id, preview },
          },
        }),
      close: (id) => {
        void call("cancel_terminal_paste", { id }).catch(() =>
          notify(t("Paste cancelled. Close the remaining paste dialog.")),
        )
      },
    })
  })
  const cancel = useCallback(
    (disconnected = true) => {
      questions.cancel()
      if (disconnected) notice.cancel()
    },
    [questions, notice],
  )
  return {
    confirmClipboardWrite: notice.request,
    cancelClipboardWrite: notice.cancel,
    confirmPaste: (reason: string, preview: string) => questions.confirm("paste", reason, preview),
    confirmLink: (url: string) =>
      questions.confirm("link", t("Check the destination before opening this link in your browser."), url),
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
            <span className="termClipboardIcon">
              <SnippetIcon symbol="doc.on.clipboard" fallback={ClipboardCopy} size={14} />
            </span>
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
            className={prompt.kind === "paste" ? "termPasteDialog" : undefined}
            title={prompt.kind === "link" ? t("Open link?") : t("Paste text that could run commands?")}
            close={() => prompt.answer(false)}
          >
            <div className="message">
              {prompt.reason}
              <pre
                dir={prompt.kind === "link" ? "ltr" : "auto"}
                className="termPastePreview"
                tabIndex={0}
              >
                {prompt.preview}
              </pre>
            </div>
            <footer>
              {prompt.kind === "paste" && (
                <button className="primary" onClick={() => prompt.answer(true)}>
                  {t("Paste")}
                </button>
              )}
              <button className="border" onClick={() => prompt.answer(false)}>
                {t("Cancel")}
              </button>
              {prompt.kind === "link" && (
                <button className="primary" onClick={() => prompt.answer(true)}>
                  {t("Open Link")}
                </button>
              )}
            </footer>
          </Modal>
        )}
      </>
    ),
  }
}
