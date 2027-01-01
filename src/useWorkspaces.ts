import { useCallback, useEffect, useMemo, useRef, useState } from "react"
import { call, desktop } from "./api"
import { topDialog } from "./EditorFrame"
import { effectiveBindings, keyTrigger } from "./terminalKeyboard"
import { layoutSnapshot, newBook, validBook, type Book, type Positions } from "./workspaceModel"
import type { Owner, Split } from "./sessionModel"

export function useWorkspaces(enabled: boolean, background: boolean, owners: Owner[], page: string,
  split: Split | undefined, order: string[], keybind: string, report: (error: unknown) => void) {
  const [book, setBook] = useState<Book>()
  const [positions, setPositions] = useState<Record<string, Positions>>({})
  const [panel, open] = useState<"commands" | "layouts">()
  const preview = useRef(false)
  const errors = useRef(report)
  errors.current = report
  const current = useRef<Book | undefined>(undefined)
  const pending = useRef<Promise<void>>(Promise.resolve())
  const timer = useRef<number | undefined>(undefined)
  const positionsChanged = useCallback((id: string, patch: Positions) => {
    setPositions(old => {
      const next = { ...old[id], ...patch }
      return JSON.stringify(next) === JSON.stringify(old[id]) ? old : { ...old, [id]: next }
    })
  }, [])
  useEffect(() => {
    const live = new Set(owners.flatMap(owner => owner.routes.map(route => route.id)))
    setPositions(old => Object.keys(old).every(id => live.has(id)) ? old :
      Object.fromEntries(Object.entries(old).filter(([id]) => live.has(id))))
  }, [owners])
  const layout = layoutSnapshot(owners, page, split, positions, order)
  const encoded = JSON.stringify(layout)
  const flush = useCallback(() => {
    clearTimeout(timer.current)
    const data = current.current
    if (data && desktop && timer.current !== undefined) {
      timer.current = undefined
      pending.current = pending.current.then(() => call<void>("save_workspaces", { data }))
        .catch(e => errors.current(e))
    }
    return pending.current
  }, [])
  const update = useCallback((patch: Partial<Book>, automatic = false) => {
    if (!current.current) return
    const next = { ...current.current, ...patch }
    current.current = next
    setBook(next)
    clearTimeout(timer.current)
    timer.current = window.setTimeout(flush, automatic ? 800 : 0)
  }, [flush])
  useEffect(() => {
    if (!enabled) return
    let alive = true
    void (desktop ? call<Book | null>("read_workspaces") : Promise.resolve(null)).then(data => {
      if (!alive) return
      if (data !== null && !validBook(data)) throw "This version cannot read the saved layouts."
      current.current = data ?? newBook()
      preview.current = !!data?.last?.windows.length
      setBook(current.current)
    }).catch(e => errors.current(e))
    return () => { alive = false }
  }, [enabled])
  useEffect(() => {
    if (!background && preview.current && book && !topDialog()) {
      preview.current = false
      if (!owners.length) open("layouts")
    }
  }, [background, !!book])
  useEffect(() => {
    if (!book || !layout.windows.length || JSON.stringify(current.current?.last) === encoded) return
    update({ last: layout }, true)
  }, [!!book, encoded, update])
  const bindings = useMemo(() => [...effectiveBindings(keybind).keys()], [keybind])
  const mac = navigator.platform.startsWith("Mac")
  function blocked(letter: string) {
    const code = (mac ? "shift+super+" : "ctrl+shift+") + letter.toLowerCase()
    return bindings.some(b => b === code || b.startsWith(code + ">"))
  }
  useEffect(() => {
    if (!book || blocked(book.shortcut)) return
    const show = (e: KeyboardEvent) => {
      if (e.repeat || e.defaultPrevented || topDialog() || !keyTrigger(e) || e.keyCode === 229 ||
          e.altKey || !e.shiftKey || e.metaKey !== mac || e.ctrlKey === mac ||
          e.key.toUpperCase() !== book.shortcut || bindings.includes(keyTrigger(e, true))) return
      e.preventDefault()
      e.stopPropagation()
      open("commands")
    }
    window.addEventListener("keydown", show, true)
    return () => window.removeEventListener("keydown", show, true)
  }, [book?.shortcut, bindings])
  return { book, open, panel, flush, layout, update, blocked, positions, positionsChanged }
}
