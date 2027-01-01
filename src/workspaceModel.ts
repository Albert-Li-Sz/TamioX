import { protocolCategory, type Protocol } from "./model.ts"
import { splitRatio, type Owner, type Split, type RouteKind } from "./sessionModel.ts"

import type { Rule } from "./historyModel.ts"

export type ToolTab = "Overview" | "Processes" | "Containers"
export type Positions = { local?: string; remote?: string; tab?: ToolTab }
export type WindowRef = {
  id: string
  host?: string
  tool: RouteKind
  protocol: Protocol
  tmux?: string
} & Positions
export type Layout = { key?: string; name: string; windows: WindowRef[]; active: string; split?: Split }
export type Mark = { name: string; color: string }
export type Book = {
  version: 1
  saved: Layout[]
  last?: Layout
  marks: Record<string, Mark>
  alerts?: Record<string, Rule>
  shortcut: string
}
export function newBook(): Book {
  return { version: 1, saved: [], marks: {}, shortcut: "P" }
}
export function restoreSplit(split: Split | undefined, ids: Map<string, string>): Split | undefined {
  if (!split || !Number.isFinite(split.ratio)) return
  const first = ids.get(split.first), second = ids.get(split.second)
  if (first && second && first !== second)
    return { first, second, stacked: split.stacked === true, ratio: splitRatio(split.ratio) }
}

export function layoutSnapshot(owners: Owner[], page: string, split: Split | undefined,
  positions: Record<string, Positions>, order: string[]) {
  // Never serialize shells. They include login details, commands and live bindings.
  const windows: WindowRef[] = []
  for (const owner of owners) for (const { id, tool, shell, protocol } of owner.routes) {
    if (shell?.container || (!owner.host && (!shell || shell.host))) continue
    const place = positions[id]
    windows.push({ id, host: owner.host?.id, tool, protocol: protocol ?? "ssh",
      tmux: shell?.tmux, local: place?.local, remote: place?.remote, tab: place?.tab })
  }
  windows.sort((a, b) => order.indexOf(a.id) - order.indexOf(b.id))
  const ids = new Map(windows.map(w => [w.id, w.id]))
  return { name: "", windows, active: ids.has(page) ? page : windows[0]?.id ?? "", split: restoreSplit(split, ids) }
}

export function validBook(value: unknown): value is Book {
  const book = value as Book
  const valid = (item: Layout) => item && typeof item.name === "string" && typeof item.active === "string" &&
    Array.isArray(item.windows) && item.windows.every(w =>
      w && typeof w.id === "string" && typeof w.protocol === "string" && Object.hasOwn(protocolCategory, w.protocol) &&
      (w.host ? typeof w.host === "string" : w.host === undefined && w.tool === "terminal") &&
      (w.tool === "monitor" ? w.protocol === "ssh" : w.tool === "files" && w.protocol === "ssh" || protocolCategory[w.protocol] === w.tool) &&
      (w.tmux === undefined || typeof w.tmux === "string" && w.protocol === "ssh" && /^(?!-)[\w-]{1,64}$/.test(w.tmux)) &&
      [w.local, w.remote].every(p => p === undefined || typeof p === "string") &&
      (!w.tab || ["Overview", "Processes", "Containers"].includes(w.tab)))
  return book?.version === 1 && Array.isArray(book.saved) && book.saved.every(valid) &&
    (!book.last || valid(book.last)) && /^[A-Z]$/.test(book.shortcut) &&
    (book.alerts === undefined || (!!book.alerts && typeof book.alerts === "object" && !Array.isArray(book.alerts) &&
      Object.values(book.alerts).every(rule => rule && typeof rule.muted === "boolean" &&
        [rule.network, rule.notify].every(v => v === undefined || typeof v === "boolean") &&
        Number.isFinite(rule.threshold) && rule.threshold > 0 && rule.threshold <= 100 &&
        Number.isFinite(rule.seconds) && rule.seconds >= 0 && Number.isFinite(rule.cooldown) && rule.cooldown > 0))) &&
    !!book.marks && typeof book.marks === "object" && Object.values(book.marks).every(mark =>
      mark && typeof mark.name === "string" && /^#[a-f0-9]{6}$/i.test(mark.color))
}
