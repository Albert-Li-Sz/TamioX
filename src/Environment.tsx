import { createContext, useContext } from "react"
import type { Mark } from "./workspaceModel"

export const Environments = createContext<Record<string, Mark>>({})
export function Environment({ id }: { id?: string }) {
  const marks = useContext(Environments)
  const mark = id && marks[id]
  return mark ? <small className="envMark" title={mark.name}>
    <i style={{ backgroundColor: mark.color }} />{mark.name}
  </small> : null
}
