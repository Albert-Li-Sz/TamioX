import { useEffect, useMemo, useRef, useState } from "react"
import { ClipboardCopy, Ellipsis, Pencil, Play, Plus, Search, TextCursorInput, X } from "lucide-react"
import { t, writeClipboard } from "./api"
import type { Snippet } from "./model"
import type { SessionState } from "./sessionModel"
import { SnippetIcon } from "./SnippetIcon"
import { snippetGroups } from "./terminalSession"

interface Props {
  snippets: Snippet[]
  state: SessionState
  remote: boolean
  close: () => void
  edit?: (snippet?: Snippet) => void
  send: (snippet: Snippet, run: boolean) => void
  notify: (message: string) => void
}

export function TerminalSnippets({ snippets, state, remote, close, edit, send, notify }: Props) {
  const [query, setQuery] = useState("")
  const [menu, setMenu] = useState<string>()
  const groups = useMemo(() => snippetGroups(snippets, query), [snippets, query])
  const footer =
    state === "ready"
      ? t("{count} saved").replace("{count}", String(snippets.length))
      : state === "connecting"
        ? t("Connecting…")
        : remote
          ? t("Reconnect to run snippets.")
          : t("Open a new shell to run snippets.")
  const actions = useRef<HTMLDivElement>(null)
  useEffect(() => {
    if (menu) actions.current?.scrollIntoView({ block: "nearest" })
  }, [menu])
  function perform(action: () => void) {
    setMenu(undefined)
    action()
  }
  return (
    <aside
      className="terminalSnippets"
      aria-label={t("Snippets")}
      onKeyDown={(e) => {
        if (e.key !== "Escape") return
        e.preventDefault()
        e.stopPropagation()
        if (menu) setMenu(undefined)
        else if (query) setQuery("")
        else close()
      }}
    >
      <div className="termSnippetHeader">
        <div className="inline">
          <strong className="grow">{t("Snippets")}</strong>
          <button className="icon" title={t("Hide snippets")} aria-label={t("Hide snippets")} onClick={close}>
            <X />
          </button>
        </div>
        {snippets.length > 0 && (
          <label>
            <Search />
            <input
              type="search"
              aria-label={t("Search snippets")}
              placeholder={t("Search snippets")}
              value={query}
              onChange={(e) => {
                setQuery(e.target.value)
                setMenu(undefined)
              }}
            />
          </label>
        )}
      </div>
      <div className="termSnippetList">
        {!groups.length && (
          <div className="termSnippetEmpty">
            <strong>{snippets.length ? t("No matches") : t("No snippets yet")}</strong>
            {!snippets.length && <p>{t("Save commands you use often and run them in this terminal.")}</p>}
          </div>
        )}
        {groups.map(([name, list]) => (
          <div key={name}>
            {name && <h3>{name}</h3>}
            {list.map((snippet) => {
              const { id, code, symbol } = snippet
              const label = snippet.name || t("Untitled")
              const blocked = state !== "ready" || !code.trim()
              const expanded = menu === id
              const run = () => perform(() => send(snippet, true))
              return (
                <div
                  key={id}
                  className="termSnippet"
                  onContextMenu={(e) => {
                    e.preventDefault()
                    e.currentTarget.querySelector<HTMLButtonElement>(".icon")?.focus()
                    setMenu(id)
                  }}
                  onBlur={(e) => {
                    if (!e.currentTarget.contains(e.relatedTarget))
                      setMenu((open) => (open === id ? undefined : open))
                  }}
                >
                  <div className="inline">
                    <button
                      className="termSnippetRun"
                      disabled={blocked}
                      title={[t("Run") + " · " + label, snippet.comment, code].filter(Boolean).join("\n")}
                      aria-label={t("Run") + " " + label}
                      onClick={run}
                    >
                      <span className="termSnippetSymbol">
                        <SnippetIcon symbol={symbol} />
                        <Play />
                      </span>
                      <span className="grow">
                        <strong>{label}</strong>
                        <span>{code.trim().split(/[\r\n]/, 1)[0]}</span>
                      </span>
                    </button>
                    <button
                      className="icon"
                      aria-expanded={expanded}
                      aria-label={t("Snippet actions") + " " + label}
                      title={t("Snippet actions")}
                      onClick={(event) => {
                        event.currentTarget.focus()
                        setMenu(expanded ? undefined : id)
                      }}
                    >
                      <Ellipsis />
                    </button>
                  </div>
                  {expanded && (
                    <div
                      ref={actions}
                      className="termSnippetActions"
                      role="group"
                      aria-label={label}
                      onMouseDown={(event) => event.preventDefault()}
                    >
                      <button disabled={blocked} onClick={run}>
                        <Play />
                        {t("Run")}
                      </button>
                      <button disabled={blocked} onClick={() => perform(() => send(snippet, false))}>
                        <TextCursorInput />
                        {t("Insert Without Running")}
                      </button>
                      <button
                        onClick={() =>
                          perform(() => {
                            void writeClipboard(code).then(
                              () => notify(t("Command copied")),
                              () => notify(t("Could not copy the command.")),
                            )
                          })
                        }
                      >
                        <ClipboardCopy />
                        {t("Copy Command")}
                      </button>
                      {edit && (
                        <button onClick={() => perform(() => edit(snippet))}>
                          <Pencil />
                          {t("Edit")}
                        </button>
                      )}
                    </div>
                  )}
                </div>
              )
            })}
          </div>
        ))}
      </div>
      <div className="termSnippetFooter">
        <small className="grow">{footer}</small>
        {edit && (
          <button className="border" onClick={() => edit()}>
            <Plus />
            {t("New Snippet")}
          </button>
        )}
      </div>
    </aside>
  )
}
