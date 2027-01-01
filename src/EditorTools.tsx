import { useState } from "react"
import { Eye, EyeOff } from "lucide-react"
import { edit, t } from "./api"
import { enabledProtocols, hostForProtocol, type Forward, type Snippet } from "./model"
import { matchesHost } from "./managementModel"
import { GroupSelect } from "./ServerPicker"
import { displayName, usePreferences } from "./preferences"
import type { EditorProps } from "./Editor"
import {
  Choices,
  CommentField,
  multiline,
  CopyButton,
  GroupField,
  useEditorAction,
} from "./EditorControls"
import { useProxyPermission } from "./EditorCredentials"
import { EditorFrame } from "./EditorFrame"
import { forwardCommand, validEndpoint, validPort } from "./editorCommands"
import { forwardLabel, forwardPort, forwardSaveKind } from "./forwardModel"
import { SnippetIcon, snippetSymbolName, snippetSymbols } from "./SnippetIcon"

export function SnippetEditor({ snippet, catalog, close, done }: EditorProps & { snippet?: Snippet }) {
  const action = useEditorAction()
  const [name, setName] = useState(snippet?.name ?? "")
  const [symbol, setSymbol] = useState(snippet?.symbol || "terminal")
  const choices =
    snippet?.symbol && !snippetSymbols.includes(snippet.symbol)
      ? [snippet.symbol, ...snippetSymbols.slice(0, -1)]
      : snippetSymbols
  const attached = catalog.hosts.filter((h) => h.startup === snippet?.id)
  async function remove() {
    if (
      snippet &&
      (await action.ask({
        title: t("Permanently delete this item?"),
        body: snippet.name,
        action: t("Delete"),
        destructive: true,
      }))
    )
      done(await edit("delete", snippet.id))
  }
  async function submit(data: FormData) {
    if (!name.trim()) return
    const record: Snippet = {
      id: snippet?.id ?? crypto.randomUUID(),
      name: name.trim(),
      code: multiline(data, "code", snippet?.code),
      symbol,
      comment: multiline(data, "comment", snippet?.comment),
      group: String(data.get("group") ?? ""),
    }
    done(await edit("snippet", record))
  }
  return (
    <EditorFrame
      title={t(snippet ? "Edit Snippet" : "New Snippet")}
      action={action}
      close={close}
      submit={submit}
      footer={
        <>
          {snippet && (
            <button
              type="button"
              className="danger"
              disabled={action.busy}
              onClick={() => void action.run(remove)}
            >
              {t("Delete…")}
            </button>
          )}
          <button type="submit" className="primary" disabled={action.busy || !name.trim()}>
            {t(snippet ? "Save" : "Create")}
          </button>
        </>
      }
    >
      <div className="editorPair">
        <label>
          {t("Name")}
          <input
            name="name"
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder={t("Restart nginx")}
            required
          />
        </label>
        <GroupField items={catalog.snippets} value={snippet?.group} />
      </div>
      <div className="editorStack">
        <span>{t("Icon")}</span>
        <div className="snippetSymbols" role="group" aria-label={t("Icon")}>
          {choices.map((s) => (
            <button
              key={s}
              type="button"
              className={s === symbol ? "primary" : ""}
              aria-pressed={s === symbol}
              title={s}
              aria-label={t(snippetSymbolName(s))}
              onClick={() => setSymbol(s)}
            >
              <SnippetIcon symbol={s} />
            </button>
          ))}
        </div>
      </div>
      <label>
        {t("Command")}
        <textarea
          rows={8}
          className="editorCommand"
          name="code"
          spellCheck={false}
          autoCapitalize="none"
          defaultValue={snippet?.code ?? "#!/bin/bash\n"}
        />
      </label>
      {attached.length > 0 && (
        <small>
          {t("Runs when a terminal opens on")} · {attached.map((h) => displayName(h)).join(", ")}
        </small>
      )}
      {/[\r\n]/.test(snippet?.comment ?? "") ? (
        <CommentField value={snippet?.comment} />
      ) : (
        <label>
          {t("Comment")}
          <input name="comment" defaultValue={snippet?.comment} placeholder={t("Optional")} />
        </label>
      )}
    </EditorFrame>
  )
}

export function ForwardEditor({
  rule,
  catalog,
  close,
  done,
  startForward,
  boundPort,
}: EditorProps & { rule?: Forward }) {
  const action = useEditorAction()
  const { redact } = usePreferences()
  const [reveal, setReveal] = useState(false)
  const [id] = useState(() => rule?.id ?? crypto.randomUUID())
  const [remote, setRemote] = useState(rule?.remote ?? false)
  const [listen, setListen] = useState(String(rule?.listen || ""))
  const [label, setLabel] = useState(() => (rule ? forwardLabel(rule) : ""))
  const [hostId, setHostId] = useState(rule?.host ?? "")
  const [destination, setDestination] = useState(rule?.destination ?? "127.0.0.1")
  const [port, setPort] = useState(String(rule?.port || ""))
  const servers = catalog.hosts.filter((h) => enabledProtocols(h).includes("ssh")).map((h) => hostForProtocol(h, "ssh"))
  const [group, setGroup] = useState(() => servers.find((h) => h.id === hostId)?.group)
  const [search, setSearch] = useState("")
  const available = servers.filter((h) => (h.group || "") === group && (redact === "none"
    ? matchesHost(h, search)
    : displayName(h, redact).toLocaleLowerCase().includes(search.trim().toLocaleLowerCase())))
  const host = available.find((h) => h.id === hostId)
  const approved = useProxyPermission(host)
  const record: Forward = {
    id,
    name: label.trim(),
    host: hostId,
    remote,
    listen: forwardPort(listen, true),
    destination: destination.trim().replace(/^\[([^\]]+)\]$/, "$1"),
    port: forwardPort(port || "0"),
  }
  const endpointValid = validEndpoint(record.destination)
  const draft = record.port === 0
  const valid = host && validPort(record.listen, true) && validPort(record.port, true) && endpointValid
  const disabled = !valid || action.busy
  const assigned = rule?.listen === 0 && !rule.remote && rule.host === hostId ? boundPort : undefined
  const preview = !remote && !record.listen && assigned ? { ...record, listen: assigned } : record
  const command = valid && !draft && host ? forwardCommand(preview, host, approved, "shell") : ""
  const hidden = redact !== "none" && !reveal
  const mac = navigator.platform.startsWith("Mac")
  const subtitle = mac
    ? t(remote ? "Server :port → this Mac → target" : "This Mac :port → server → target")
    : t(remote ? "Server :port → this computer → target" : "This computer :port → server → target")
  const bindHint = t("The listener uses loopback only. Leave blank or enter 0 to assign a free port.")
  const placeholder = t(remote ? "Remote" : "Local") + " · " + (listen || t("Automatic")) + " → " + (port || "…")
  async function submit(_data: FormData, intent: string) {
    const kind = forwardSaveKind(record.port, intent === "start")
    if (!valid || !kind) return
    const next = await edit(kind, record)
    const saved = next.forwards.find((f) => f.id === id)
    done(next)
    if (intent === "start" && saved?.port) startForward?.(saved, next)
  }
  return (
    <EditorFrame
      title={t(rule ? "Edit Port Forward" : "New Port Forward")}
      subtitle={subtitle}
      action={action}
      close={close}
      submit={submit}
      footer={
        <>
          <button type="submit" disabled={disabled} className={startForward && !draft ? "border" : "primary"}>
            {t(draft ? "Save Draft" : "Save")}
          </button>
          {startForward && (
            <button type="submit" disabled={disabled || draft} className={draft ? "border" : "primary"} value="start">
              {t("Save and Start")}
            </button>
          )}
        </>
      }
    >
      <div className="editorPair forwardOrientation">
        <div className="editorControl">
          <span>{t("Orientation")}</span>
          <Choices
            label="Orientation"
            options={[
              ["local", "Listen local"],
              ["remote", "Listen remote"],
            ]}
            selected={remote ? "remote" : "local"}
            select={(value) => setRemote(value === "remote")}
          />
        </div>
        <label>
          {t("Label")}
          <input
            name="name"
            type={hidden ? "password" : "text"}
            autoComplete="off"
            value={label}
            placeholder={placeholder}
            onChange={(e) => setLabel(e.target.value)}
          />
        </label>
      </div>
      <div className="editorPair">
        <label title={bindHint}>
          {t("Bind port")}
          <input
            name="listen"
            inputMode="numeric"
            aria-description={bindHint}
            aria-invalid={!validPort(record.listen, true)}
            value={listen}
            onChange={(e) => setListen(e.target.value)}
            placeholder="5433"
          />
        </label>
        <label>{t("Group")}
          <GroupSelect hosts={servers} value={group} change={(g) => { setGroup(g); setSearch(""); setHostId(""); setReveal(false) }} />
        </label>
      </div>
      <div className="editorPair">
        <label>
          {t("Search servers")}
          <input type="search" disabled={group === undefined} value={search} autoComplete="off"
            onChange={(e) => { setSearch(e.target.value); setHostId(""); setReveal(false) }} />
        </label>
        <label>
          {t("Forward through")}
          <select
            name="host"
            disabled={group === undefined}
            required
            value={hostId}
            title={host ? displayName(host) : undefined}
            onChange={(e) => {
              setHostId(e.target.value)
              setReveal(false)
            }}
          >
            <option value="">{t("Choose a server")}</option>
            {available.map((h) => (
              <option key={h.id} value={h.id}>
                {displayName(h)}
              </option>
            ))}
          </select>
        </label>
      </div>
      <div className="editorPair">
        <label>
          {t("Target host")}
          <input
            name="destination"
            type={hidden ? "password" : "text"}
            autoComplete="off"
            required
            value={destination}
            spellCheck={false}
            autoCapitalize="none"
            onChange={(e) => setDestination(e.target.value)}
            placeholder="127.0.0.1"
          />
        </label>
        <label>
          {t("Target port")}
          <input
            name="port"
            inputMode="numeric"
            aria-invalid={!validPort(record.port, true)}
            value={port}
            onChange={(e) => setPort(e.target.value)}
            placeholder="5432"
          />
        </label>
      </div>
      {!endpointValid && destination && (
        <small className="danger">{t("Enter an IP address or hostname.")}</small>
      )}
      {(!validPort(record.listen, true) || !validPort(record.port, true)) && (
        <small className="danger">{t("Enter whole port numbers from 0 to 65535.")}</small>
      )}
      <div className="editorStack">
        <span>{t("Equivalent command")}</span>
        <div className="editorLine">
          {draft ? (
            <small className="grow">{t("Set a target port before starting this forward.")}</small>
          ) : (
            <pre className="grow" title={!hidden && command ? command : undefined}>
              {hidden && command ? "••••••" : command || "—"}
            </pre>
          )}
          {redact !== "none" && (
            <button
              type="button"
              className="icon"
              aria-label={t(hidden ? "Show label, target and command" : "Hide label, target and command")}
              title={t(hidden ? "Show label, target and command" : "Hide label, target and command")}
              onClick={() => setReveal(!reveal)}
            >
              {hidden ? <Eye /> : <EyeOff />}
            </button>
          )}
          <CopyButton value={command} />
        </div>
        {valid && !draft && !command && (
          <small>
            {t(
              !approved
                ? "Approve the proxy command in the server editor before copying."
                : !remote && !record.listen
                  ? "Start the forward to assign a local port, or enter a fixed port to copy the command."
                  : "This configuration cannot be copied as an SSH command.",
            )}
          </small>
        )}
      </div>
    </EditorFrame>
  )
}
