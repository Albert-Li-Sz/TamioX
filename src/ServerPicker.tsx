import { Environment } from "./Environment"
import { useId, useState } from "react"
import { Search, Server } from "lucide-react"
import { t } from "./api"
import { Modal } from "./EditorFrame"
import { displayName, usePreferences } from "./preferences"
import { hostPort, matchesHost, serverGroups } from "./managementModel"
import type { Host } from "./model"

export function GroupSelect({ hosts, value, change, disabled }: {
  hosts: Host[]
  value?: string
  change: (group: string) => void
  disabled?: boolean
}) {
  const { redact } = usePreferences()
  const groups = [...serverGroups(hosts)]
  return (
    <select className="serverGroupSelect" aria-label={t("Group")} disabled={disabled}
      value={value === undefined ? "" : ":" + value}
      onChange={(event) => change(event.target.value.slice(1))}>
      <option value="" disabled>{t("Choose a group")}</option>
      {groups.map(([group, items], index) => (
        <option key={group} value={":" + group}>
          {!group ? t("Ungrouped") : redact === "none" ? group : t("Group") + " " + (index + 1)} · {items.length}
        </option>
      ))}
    </select>
  )
}

export function SourcePicker({
  hosts,
  close,
  choose,
  shortcuts,
  title,
}: {
  title?: string
  shortcuts?: React.ReactNode
  hosts: Host[]
  close: () => void
  choose: (id: string) => void
}) {
  const { redact } = usePreferences()
  const [query, setQuery] = useState("")
  const [selected, select] = useState<string>()
  const group = useId()
  const [scope, setScope] = useState<string>()
  const visible = hosts.filter((host) => (host.group || "") === scope).filter((host) =>
    redact === "none"
      ? matchesHost(host, query)
      : displayName(host, redact).toLocaleLowerCase().includes(query.trim().toLocaleLowerCase()),
  )
  const target = visible.find((host) => host.id === selected) ?? visible[0]
  return (
    <Modal title={title ?? t("Select a server")} wide close={close}>
      <div className="managementPicker fb-picker">
        {shortcuts}
        <GroupSelect hosts={hosts} value={scope} change={(g) => { setScope(g); setQuery(""); select(undefined) }} />
        <div className="inline">
          <div className="search">
            <Search />
            <input
              disabled={scope === undefined}
              type="search"
              placeholder={t("Search servers")}
              aria-label={t("Search servers")}
              value={query}
              onChange={(e) => {
                setQuery(e.target.value)
                select(undefined)
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.nativeEvent.isComposing && target) {
                  e.preventDefault()
                  choose(target.id)
                }
              }}
            />
          </div>
        </div>
        <div className="managementChoices">
          {!visible.length && <p className="muted">{t(scope === undefined ? "Choose a group" : "No matches")}</p>}
          {visible.map((item) => (
            <label key={item.id} className={item === target ? "chosen" : ""}>
              <input
                type="radio"
                name={group}
                checked={item === target}
                onChange={() => select(item.id)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") choose(item.id)
                }}
              />
              <Server />
              <span className="grow">
                <bdi>{displayName(item, redact)} <Environment id={item.id} /></bdi>
                {redact === "none" && <small>{hostPort(item.address, item.port)}</small>}
              </span>
              {redact === "none" && item.group && <span className="managementTag">{item.group}</span>}
            </label>
          ))}
        </div>
      </div>
      <footer>
        <button className="border" onClick={close}>
          {t("Cancel")}
        </button>
        <button className="primary" disabled={!target} onClick={() => target && choose(target.id)}>
          {t("Connect")}
        </button>
      </footer>
    </Modal>
  )
}
