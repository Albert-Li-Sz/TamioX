import { useState } from "react"
import { Eye, EyeOff } from "lucide-react"
import { edit, t } from "./api"
import type { Forward, Snippet } from "./model"
import { displayName, usePreferences } from "./preferences"
import type { EditorProps } from "./Editor"
import {
  Choices,
  CommentField,
  multiline,
  CopyButton,
  GroupField,
  readText,
  useEditorAction,
} from "./EditorControls"
import { useProxyPermission } from "./EditorCredentials"
import { EditorFrame } from "./EditorFrame"
import { forwardCommand, validEndpoint, validPort } from "./editorCommands"
import { SnippetIcon, snippetSymbolName, snippetSymbols } from "./SnippetIcon"

export function SnippetEditor({ snippet, catalog, close, done }: EditorProps & { snippet?: Snippet }) {
  const action = useEditorAction()
  const [name, setName] = useState(snippet?.name ?? "")
  const [symbol, setSymbol] = useState(snippet?.symbol || "terminal")
  const [code, setCode] = useState(snippet?.code ?? "#!/bin/bash\n")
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
    if (!name.trim() || !code.trim()) return
    const record: Snippet = {
      id: snippet?.id ?? crypto.randomUUID(),
      name: name.trim(),
      code: multiline(data, "code", snippet?.code),
      symbol,
      comment: multiline(data, "comment", snippet?.comment),
      group: readText(data, "group"),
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
          <button type="submit" className="primary" disabled={action.busy || !name.trim() || !code.trim()}>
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
              title={t(snippetSymbolName(s))}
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
          required
          spellCheck={false}
          autoCapitalize="none"
          value={code}
          onChange={(e) => setCode(e.target.value)}
        />
      </label>
      {attached.length > 0 && (
        <small>
          {t("Runs when a terminal opens on")} · {attached.map((h) => displayName(h)).join(", ")}
        </small>
      )}
      <CommentField value={snippet?.comment} />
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
  const [listen, setListen] = useState(String(rule?.listen ?? ""))
  const [hostId, setHostId] = useState(rule?.host ?? "")
  const [destination, setDestination] = useState(rule?.destination ?? "127.0.0.1")
  const [port, setPort] = useState(String(rule?.port ?? ""))
  const host = catalog.hosts.find((h) => h.id === hostId)
  const approved = useProxyPermission(host)
  const record: Forward = {
    id,
    name: rule?.name ?? "",
    host: hostId,
    remote,
    listen: Number(listen),
    destination: destination.trim().replace(/^\[([^\]]+)\]$/, "$1"),
    port: Number(port),
  }
  const endpointValid = validEndpoint(record.destination)
  const valid =
    host && listen !== "" && validPort(record.listen, true) && validPort(record.port) && endpointValid
  const disabled = !valid || action.busy
  const assigned = rule?.listen === 0 && !rule.remote && rule.host === hostId ? boundPort : undefined
  const preview = !remote && !record.listen && assigned ? { ...record, listen: assigned } : record
  const command = valid && host ? forwardCommand(preview, host, approved) : ""
  const hidden = redact !== "none" && !reveal
  const placeholder = `${t(remote ? "Remote" : "Local")} · ${listen || "…"} → ${port || "…"}`
  async function submit(data: FormData, intent: string) {
    if (!valid) return
    const next = await edit("forward", { ...record, name: readText(data, "name") || placeholder })
    const saved = next.forwards.find((f) => f.id === id)
    done(next)
    if (intent === "start" && saved) startForward?.(saved, next)
  }
  return (
    <EditorFrame
      title={t(rule ? "Edit Port Forward" : "New Port Forward")}
      subtitle={t(remote ? "Server → this computer → target" : "This computer → server → target")}
      action={action}
      close={close}
      submit={submit}
      footer={
        <>
          <button type="submit" disabled={disabled} className={startForward ? "border" : "primary"}>
            {t("Save")}
          </button>
          {startForward && (
            <button type="submit" disabled={disabled} className="primary" value="start">
              {t("Save and Start")}
            </button>
          )}
        </>
      }
    >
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
      <div className="editorPair">
        <label>
          {t("Listen port")}
          <input
            name="listen"
            type="number"
            required
            value={listen}
            onChange={(e) => setListen(e.target.value)}
            min={0}
            max={65535}
            placeholder="5433"
          />
        </label>
        <label>
          {t("Forward through")}
          <select
            name="host"
            required
            value={hostId}
            onChange={(e) => {
              setHostId(e.target.value)
              setReveal(false)
            }}
          >
            <option value="">{t("Select a server")}</option>
            {catalog.hosts.map((h) => (
              <option key={h.id} value={h.id}>
                {displayName(h)}
              </option>
            ))}
          </select>
        </label>
      </div>
      <small>
        {t("Listens on the loopback address only.")} {t("Use 0 to assign a free port when starting.")}
      </small>
      <div className="editorPair">
        <label>
          {t("Target host")}
          <input
            name="destination"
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
            type="number"
            required
            value={port}
            onChange={(e) => setPort(e.target.value)}
            min={1}
            max={65535}
            placeholder="5432"
          />
        </label>
      </div>
      {!endpointValid && destination && (
        <small className="danger">{t("Enter an IP address or hostname.")}</small>
      )}
      <label>
        {t("Label")}
        <input name="name" defaultValue={rule?.name} placeholder={placeholder} />
      </label>
      <div className="editorStack">
        <span>{t("Equivalent command")}</span>
        <div className="editorLine">
          <pre className="grow">{hidden && command ? "••••••" : command || "—"}</pre>
          {redact !== "none" && command && (
            <button
              type="button"
              className="icon"
              aria-label={t(hidden ? "Show" : "Hide")}
              onClick={() => setReveal(!reveal)}
            >
              {hidden ? <Eye /> : <EyeOff />}
            </button>
          )}
          <CopyButton value={command} />
        </div>
        {valid && !command && (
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
