import { useEffect, useImperativeHandle, useRef, useState, type Ref } from "react"
import { CaseSensitive, ChevronDown, ChevronUp, X } from "lucide-react"
import { SearchAddon, type ISearchResultChangeEvent } from "@xterm/addon-search"
import type { Terminal } from "@xterm/xterm"
import { t } from "./api"
import { searchSurface } from "./terminalSession"

const decorations = {
  matchBorder: "#e6a52d",
  matchOverviewRuler: "#e6a52d",
  activeMatchBorder: "#448cff",
  activeMatchColorOverviewRuler: "#448cff",
}

export interface TerminalFinder {
  attach: (term: Terminal) => void
  action: (name: string) => boolean
}

export function TerminalFind({ ref }: { ref: Ref<TerminalFinder> }) {
  const input = useRef<HTMLInputElement>(null)
  const instance = useRef<{ term: Terminal; surface: Terminal; search: SearchAddon } | null>(null)
  const pending = useRef<ReturnType<typeof setTimeout> | undefined>(undefined)
  const [query, setQuery] = useState("")
  const [open, setOpen] = useState(false)
  const [caseSensitive, setCaseSensitive] = useState(false)
  const [results, setResults] = useState<ISearchResultChangeEvent>()
  const move = (previous: boolean) => {
    const search = instance.current?.search
    if (!search || !query) return
    clearTimeout(pending.current)
    const options = { caseSensitive, decorations }
    if (previous) search.findPrevious(query, options)
    else search.findNext(query, options)
  }
  const close = () => {
    instance.current?.search.clearDecorations()
    instance.current?.surface.clearSelection()
    instance.current?.term.focus()
    setOpen(false)
  }
  useEffect(() => {
    if (!open) return
    const search = instance.current?.search
    setResults(undefined)
    // The addon caches decorations by query, even when case matching changes.
    search?.clearDecorations()
    if (!query) {
      instance.current?.surface.clearSelection()
      return
    }
    // Avoid scanning a large scrollback for every intermediate IME keystroke.
    pending.current = setTimeout(
      () => search?.findNext(query, { caseSensitive, incremental: true, decorations }),
      100,
    )
    return () => clearTimeout(pending.current)
  }, [query, caseSensitive, open])
  useEffect(() => {
    if (open) input.current?.select()
  }, [open])
  useImperativeHandle(ref, () => ({
    attach(term) {
      const search = new SearchAddon()
      const surface = searchSurface(term)
      term.loadAddon({ activate: () => search.activate(surface), dispose: () => search.dispose() })
      search.onDidChangeResults(setResults)
      instance.current = { term, surface, search }
      setOpen(false)
      setQuery("")
      setCaseSensitive(false)
      setResults(undefined)
    },
    action(name) {
      if (name === "end_search") {
        if (!open) return false
        close()
        return true
      }
      if (
        name === "navigate_search:next" ||
        name === "search_next" ||
        name === "navigate_search:previous" ||
        name === "search_previous"
      ) {
        if (!open || !query) return false
        move(name.endsWith("previous"))
        return true
      }
      if (name === "search_selection") {
        const text = instance.current?.term.getSelection()
        if (!text) return false
        setQuery(text)
      } else if (name.startsWith("search:")) setQuery(name.slice(7))
      else if (name !== "start_search") return false
      setOpen(true)
      input.current?.select()
      return true
    },
  }))
  if (!open) return null
  const counter = !results
    ? ""
    : results.resultIndex < 0
      ? results.resultCount
        ? String(results.resultCount) + "+"
        : t("No matches")
      : results.resultIndex + 1 + " / " + results.resultCount
  return (
    <div
      role="search"
      className="termFind"
      onKeyDown={(e) => {
        if (e.nativeEvent.isComposing) return
        if (e.key === "Escape") close()
        else if (e.key === "Enter" && e.target === input.current) move(e.shiftKey)
        else return
        e.preventDefault()
        e.stopPropagation()
      }}
    >
      <input
        ref={input}
        aria-label={t("Find in terminal")}
        placeholder={t("Find in terminal")}
        autoComplete="off"
        spellCheck={false}
        value={query}
        onChange={(e) => setQuery(e.target.value)}
      />
      <small aria-live="polite">{counter}</small>
      <button
        className="icon"
        aria-pressed={caseSensitive}
        title={t("Match case")}
        aria-label={t("Match case")}
        onClick={() => setCaseSensitive(!caseSensitive)}
      >
        <CaseSensitive />
      </button>
      <button
        className="icon"
        disabled={!query}
        title={t("Previous match")}
        aria-label={t("Previous match")}
        onClick={() => move(true)}
      >
        <ChevronUp />
      </button>
      <button
        className="icon"
        disabled={!query}
        title={t("Next match")}
        aria-label={t("Next match")}
        onClick={() => move(false)}
      >
        <ChevronDown />
      </button>
      <button className="icon" title={t("Close")} aria-label={t("Close")} onClick={close}>
        <X />
      </button>
    </div>
  )
}
