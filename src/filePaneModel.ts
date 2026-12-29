import type { FileLocation, Listing } from "./fileOperations"

/** Only a successful listing grants access to actions and drop targets. */
export type DirectoryView = { folder: FileLocation; listing?: Listing }

export function afterReadError(view: DirectoryView | undefined, requested: FileLocation, mutation: boolean) {
  // A failed jump didn't touch the old directory. A failed refresh or edit
  // may have raced an external change or partially applied a batch.
  if (!mutation && view?.listing && view.folder.path !== requested.path) return view
  return { folder: view?.folder ?? requested }
}

export function arrivalPane(host: string, views: { host?: string | null }[]) {
  if (views[1]?.host === host) return 1
  if (views[0]?.host === host) return 0
  return undefined
}

export function toggleHiddenShortcut(
  event: Pick<KeyboardEvent, "key" | "code" | "shiftKey" | "altKey" | "metaKey" | "ctrlKey">,
) {
  return (
    (event.metaKey || event.ctrlKey) &&
    event.shiftKey &&
    !event.altKey &&
    (event.key === "." || event.key === ">" || event.code === "Period")
  )
}
