import { useLayoutEffect, useMemo, useRef, useState, type MouseEvent } from "react"
import { ClipboardCopy, CodeXml, Ellipsis, Pencil, Play, Plus, Search, TextCursorInput, X } from "lucide-react"
import { call, desktop, t, writeClipboard } from "./api"
import { useMenu, type MenuAction } from "./ManagementControls"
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
  const menu = useMenu()
  const groups = useMemo(() => snippetGroups(snippets, query), [snippets, query])
  const target = snippets.find((s) => s.id === menu.id)
  const blocked = state !== "ready"
  const footer =
    state === "ready"
      ? t("{count} saved").replace("{count}", String(snippets.length))
      : state === "connecting"
        ? t("Connecting…")
        : remote
          ? t("Reconnect to run snippets.")
          : t("Open a new shell to run snippets.")
  const revision = useRef(0)
  useLayoutEffect(() => {
    revision.current++
  }, [snippets, state])
  function execute(snippet: Snippet, run: boolean) {
    if (blocked) return
    if (!snippet.code.trim() || snippet.code.includes("\0")) notify(t("This snippet has no valid command to run."))
    else send(snippet, run)
  }
  function actions(snippet: Snippet): MenuAction[] {
    const entries: MenuAction[] = [
      { label: t("Run"), icon: Play, disabled: blocked, run: () => execute(snippet, true) },
      {
        label: t("Insert Without Running"),
        icon: TextCursorInput,
        disabled: blocked,
        run: () => execute(snippet, false),
      },
      {
        label: t("Copy Command"),
        icon: ClipboardCopy,
        disabled: !snippet.code,
        run: () =>
          void writeClipboard(snippet.code).then(
            () => notify(t("Command copied")),
            () => notify(t("Could not copy the command.")),
          ),
      },
    ]
    if (edit) entries.push({ label: t("Edit"), icon: Pencil, run: () => edit(snippet) })
    return entries
  }
  async function showMenu(event: MouseEvent<HTMLElement>, snippet: Snippet) {
    if (!desktop || !navigator.platform.startsWith("Mac") || !(event.clientX || event.clientY))
      return menu.show(event, snippet.id)
    event.preventDefault()
    event.stopPropagation()
    const trigger = event.currentTarget
    const opened = revision.current
    const entries = actions(snippet)
    const index = await call<number | null>("snippet_menu", {
      entries: entries.map(({ label, disabled }) => [label, !disabled]),
    }).catch(() => null)
    // Never send the old command after reconnecting or switching sessions.
    if (opened !== revision.current || !trigger.isConnected || trigger.closest("[hidden]")) return
    if (index === null) trigger.querySelector<HTMLButtonElement>(".snippetMore")?.click()
    else if (entries[index] && !entries[index].disabled) entries[index].run()
  }
  return (
    <aside
      className="terminalSnippets"
      aria-label={t("Snippets")}
      onKeyDown={(e) => {
        if (e.key !== "Escape") return
        e.preventDefault()
        e.stopPropagation()
        if (query) setQuery("")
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
              onChange={(e) => setQuery(e.target.value)}
            />
          </label>
        )}
      </div>
      <div className="termSnippetList">
        {!groups.length && (
          <div className="termSnippetEmpty">
            {snippets.length ? <Search /> : <CodeXml />}
            <strong>{snippets.length ? t("No matches") : t("No snippets yet")}</strong>
            {!snippets.length && <p>{t("Save commands you use often and run them in this terminal.")}</p>}
            {!snippets.length && edit && (
              <button className="primary" onClick={() => edit()}>
                {t("New Snippet")}
              </button>
            )}
          </div>
        )}
        {groups.map(([name, list]) => (
          <div key={name}>
            {name && <h3>{name}</h3>}
            {list.map((snippet) => {
              const { id, code, symbol } = snippet
              const label = snippet.name || t("Untitled")
              const command = code.trim()
              const tip = blocked ? footer : command || t("This snippet has no valid command to run.")
              return (
                <div
                  key={id}
                  className="termSnippet"
                  tabIndex={-1}
                  onContextMenu={(e) => void showMenu(e, snippet)}
                >
                  <div className="inline" title={tip}>
                    <button
                      className="termSnippetRun"
                      disabled={blocked}
                      title={tip}
                      aria-label={t("Run") + " " + label}
                      onClick={() => execute(snippet, true)}
                    >
                      <span className="termSnippetSymbol" title={symbol || "terminal"}>
                        <SnippetIcon symbol={symbol} />
                      </span>
                      <span className="grow">
                        <strong>{label}</strong>
                        <span>{command.split(/[\r\n]/, 1)[0]}</span>
                      </span>
                      <Play className="termSnippetPlay" />
                    </button>
                    <button
                      className="icon snippetMore"
                      aria-haspopup="menu"
                      aria-expanded={menu.id === id}
                      aria-label={t("Snippet actions") + " " + label}
                      title={t("Snippet actions")}
                      onClick={(event) => menu.show(event, id)}
                    >
                      <Ellipsis />
                    </button>
                  </div>
                </div>
              )
            })}
          </div>
        ))}
      </div>
      {menu.render(target ? actions(target) : [])}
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
