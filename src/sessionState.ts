import { loginAccounts } from "./fileOperations.ts"
import type { Host, Identity } from "./model.ts"
import { monitorRoute, recentAfterClose, type Owner, type SessionState } from "./sessionModel.ts"
import type { Shell } from "./Terminal"

export interface Directory {
  path: string
  serial: number
  account?: string
}

// Every open view belongs to one store, so a close or a catalog change moves
// them together instead of through eight independent state updates.
export interface SessionStore {
  shells: Shell[]
  files: string[]
  monitors: string[]
  desktops: string[]
  states: Record<string, SessionState>
  titles: Record<string, string>
  directories: Record<string, Directory>
  recent: string[]
}

export const emptySessions: SessionStore = {
  shells: [],
  files: [],
  monitors: [],
  desktops: [],
  states: {},
  titles: {},
  directories: {},
  recent: [],
}

export type SessionAction =
  | { type: "shell"; shell: Shell }
  | { type: "account"; id: string; account: string }
  | { type: "files"; route: string }
  | { type: "monitor"; id: string }
  | { type: "desktop"; route: string }
  | { type: "state"; id: string; state: SessionState }
  | { type: "title"; id: string; title: string }
  | { type: "visit"; id: string }
  | { type: "directory"; host: string; path: string; account: string }
  | { type: "catalog"; retired: Set<string>; hosts: Map<string, Host>; identities: Identity[] }
  | { type: "close"; closing: Set<string>; owners: Owner[] }

function without<T>(record: Record<string, T>, closed: Set<string>) {
  return Object.fromEntries(Object.entries(record).filter(([id]) => !closed.has(id)))
}

function add(list: string[], value: string) {
  return list.includes(value) ? list : [...list, value]
}

export function sessions(state: SessionStore, action: SessionAction): SessionStore {
  switch (action.type) {
    case "shell":
      return { ...state, shells: [...state.shells, action.shell] }
    case "account": {
      const shells = state.shells.map((item) =>
        item.id === action.id && item.binding
          ? { ...item, binding: { ...item.binding, account: action.account } }
          : item,
      )
      return { ...state, shells }
    }
    case "files": {
      const files = add(state.files, action.route)
      return files === state.files ? state : { ...state, files }
    }
    case "monitor": {
      const monitors = add(state.monitors, action.id)
      return monitors === state.monitors ? state : { ...state, monitors }
    }
    case "desktop": {
      const desktops = add(state.desktops, action.route)
      return desktops === state.desktops ? state : { ...state, desktops }
    }
    case "state":
      return state.states[action.id] === action.state || !state.shells.some((s) => s.id === action.id)
        ? state
        : { ...state, states: { ...state.states, [action.id]: action.state } }
    case "title":
      return state.titles[action.id] === action.title || !state.shells.some((s) => s.id === action.id)
        ? state
        : { ...state, titles: { ...state.titles, [action.id]: action.title } }
    case "visit":
      return { ...state, recent: [action.id, ...state.recent.filter((id) => id !== action.id)] }
    case "directory": {
      const current = state.directories[action.host]
      return current?.path === action.path && current.account === action.account
        ? state
        : {
            ...state,
            directories: {
              ...state.directories,
              [action.host]: {
                path: action.path,
                account: action.account,
                serial: (current?.serial ?? 0) + 1,
              },
            },
          }
    }
    case "catalog": {
      // A remembered folder belongs to one login. Drop it when the server, its
      // account or its identity changed, so the pane asks for a folder again.
      const retired = new Set(action.retired)
      for (const [id, { account }] of Object.entries(state.directories)) {
        const host = action.hosts.get(id)
        if (!host || !account || !loginAccounts(host, action.identities).has(account)) retired.add(id)
      }
      return retired.size ? { ...state, directories: without(state.directories, retired) } : state
    }
    case "close":
      return {
        shells: state.shells.filter((shell) => !action.closing.has(shell.id)),
        files: state.files.filter((id) => !action.closing.has(id)),
        monitors: state.monitors.filter((id) => !action.closing.has(monitorRoute(id))),
        desktops: state.desktops.filter((id) => !action.closing.has(id)),
        states: without(state.states, action.closing),
        titles: without(state.titles, action.closing),
        directories: state.directories,
        recent: recentAfterClose(action.owners, state.recent, action.closing),
      }
  }
}
