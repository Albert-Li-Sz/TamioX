import { useEffect, useState, type ReactNode } from "react"
import { ChevronRight } from "lucide-react"
import { call, edit, t } from "./api"
import type { Auth, Catalog, Identity } from "./model"
import { displayName } from "./preferences"
import {
  Choices,
  CommentField,
  multiline,
  GroupField,
  SecretField,
  readText,
  useEditorAction,
} from "./EditorControls"
import { AgentFields, KeyFields, PublicKey, authorize, readSecret } from "./EditorCredentials"
import { EditorFrame } from "./EditorFrame"

type IdentityProps = {
  identity?: Identity
  catalog: Catalog
  done: (catalog: Catalog) => void
  created?: (id: string) => void
  close?: () => void
  tools?: ReactNode
  onDirty?: (dirty: boolean) => void
}

export function IdentityForm(props: IdentityProps) {
  const [revision, setRevision] = useState(0)
  return (
    <IdentityEditor
      key={`${props.identity?.id}:${revision}`}
      {...props}
      reset={() => setRevision((value) => value + 1)}
    />
  )
}

function IdentityEditor({
  identity,
  catalog,
  close,
  tools,
  done,
  created,
  onDirty,
  reset,
}: IdentityProps & { reset: () => void }) {
  const action = useEditorAction()
  const [id] = useState(() => identity?.id ?? crypto.randomUUID())
  const [original] = useState(identity)
  const [method, setMethod] = useState<Auth>(identity?.auth ?? "key")
  const [name, setName] = useState(identity?.name ?? "")
  const [generate, setGenerate] = useState(false)
  const [dirty, setDirty] = useState(false)
  const [automatic, setAutomatic] = useState(identity?.automatic ?? false)
  const usedBy = catalog.hosts.filter((h) => h.auth === "identity" && h.identity === id)
  const embedded = !close
  const stale =
    original &&
    identity &&
    (Object.keys(identity) as (keyof Identity)[]).some((key) => original[key] !== identity[key])
  useEffect(() => {
    onDirty?.(dirty)
  }, [dirty, onDirty])
  useEffect(() => {
    if (!dirty && stale && !action.busy) reset()
  }, [dirty, stale, action.busy, reset])
  async function submit(data: FormData) {
    if (!name.trim() || (embedded && !dirty)) return
    if (stale) throw t("This identity changed while you were editing. Reload it before saving.")
    const secret = readSecret(data, method)
    const record: Identity = {
      id,
      name: name.trim(),
      group: readText(data, "group"),
      comment: multiline(data, "comment", identity?.comment),
      auth: method,
      automatic,
      username: readText(data, "username"),
      publicKey: readText(data, "publicKey"),
      agentSocket: readText(data, "agentSocket"),
      agentKey: readText(data, "agentKey"),
    }
    if (/PRIVATE KEY-----/i.test(record.publicKey || record.agentKey || ""))
      throw t("Use only a public key in this field.")
    if (
      identity &&
      identity.auth !== method &&
      !(await action.ask({
        title: t("Replace the saved credential?"),
        body: t("Servers using this identity will use the new sign-in method."),
        action: t("Replace"),
        destructive: true,
      }))
    )
      return
    const trustProxy = await authorize(action, record, identity, generate || !!secret)
    if (trustProxy === null) return
    const next = generate
      ? await call<Catalog>("generate_identity", {
          identity: record,
          passphrase: String(data.get("passphrase") ?? ""),
          replace: !!identity,
          trustProxy,
        })
      : await edit("identity", record, secret, trustProxy)
    const key = next.identities.find((i) => i.id === id)?.publicKey
    if (generate && key) {
      await action.ask({
        title: t("Ed25519 key saved"),
        body: (
          <>
            <p>{t("Add the public key to ~/.ssh/authorized_keys on the server.")}</p>
            <PublicKey value={key} />
          </>
        ),
        action: t("Done"),
        info: true,
      })
    }
    onDirty?.(false)
    done(next)
    created?.(id)
    if (embedded) reset()
  }

  return (
    <EditorFrame
      title={t(identity ? "Edit Identity" : "New Identity")}
      action={action}
      embedded={embedded}
      changed={() => setDirty(true)}
      close={close ?? reset}
      submit={submit}
      footer={
        <>
          {(embedded || stale) && (
            <button type="button" className="border" disabled={!dirty || action.busy} onClick={reset}>
              {t(stale ? "Reload" : "Revert")}
            </button>
          )}
          <button className="primary" disabled={action.busy || !name.trim() || stale || (embedded && !dirty)}>
            {t(generate ? "Generate and Save" : "Save")}
          </button>
        </>
      }
    >
      {stale && (
        <p className="danger">
          {t("This identity changed while you were editing. Reload it before saving.")}
        </p>
      )}
      {identity && (
        <div className="editorUsage">
          <div className="grow">
            {usedBy.length === 0 ? (
              <small>{t("Not used by any server")}</small>
            ) : (
              <details open={usedBy.length <= 4}>
                <summary>
                  <ChevronRight />
                  {t("Used by")} · {usedBy.length}
                </summary>
                <div>{usedBy.map((h) => displayName(h)).join(", ")}</div>
              </details>
            )}
          </div>
          {tools}
        </div>
      )}
      <div className="editorPair">
        <label>
          {t("Name")}
          <input
            name="name"
            required
            value={name}
            placeholder={t("Deploy key")}
            onChange={(e) => setName(e.target.value)}
          />
        </label>
        <GroupField items={catalog.identities} value={identity?.group} />
      </div>
      <div className="editorControl">
        <span>{t("Authentication")}</span>
        <Choices
          label="Authentication"
          options={[
            ["key", "SSH key"],
            ["agent", "SSH agent"],
            ["password", "Password"],
          ]}
          selected={method}
          select={(auth) => {
            if (auth !== method) setGenerate(false)
            setMethod(auth)
          }}
        />
      </div>
      {method === "password" && <SecretField retain={identity?.auth === "password"} />}
      {method === "key" && (
        <KeyFields
          identity
          original={identity}
          action={action}
          generate={generate}
          changed={() => setDirty(true)}
          setGenerate={(value) => {
            if (value && !name.trim()) setName(t("Ed25519 key"))
            setGenerate(value)
            setDirty(true)
          }}
        />
      )}
      {method === "agent" && <AgentFields original={identity} action={action} />}
      <div className="editorPair">
        <label>
          {t("Username")}
          <input name="username" defaultValue={identity?.username} placeholder={t("Optional")} />
        </label>
        <CommentField value={identity?.comment} />
      </div>
      <div className="editorStack">
        <label className="editorCheck">
          <input type="checkbox" checked={automatic} onChange={(e) => setAutomatic(e.target.checked)} />
          {t("Allow automatic sign-in")}
        </label>
        <small>
          {t("Servers approved for automatic sign-in can use this identity, including its password if set.")}
        </small>
      </div>
    </EditorFrame>
  )
}
