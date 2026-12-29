import {
  useEffect,
  useImperativeHandle,
  useLayoutEffect,
  useRef,
  useState,
  type ReactNode,
  type Ref,
} from "react"
import { ChevronRight } from "lucide-react"
import { edit, t } from "./api"
import type { Auth, Catalog, Identity } from "./model"
import { displayName } from "./preferences"
import { Choices, CommentField, multiline, GroupField, readText, useEditorAction } from "./EditorControls"
import { CredentialFields, authorize, readSecret } from "./EditorCredentials"
import { EditorFrame } from "./EditorFrame"
import { affectedIdentityPins } from "./identityModel"

export type IdentitySelection = {
  beforeSelect: () => Promise<"ready" | "invalid" | "blocked">
}

type IdentityProps = {
  identity?: Identity
  catalog: Catalog
  done: (catalog: Catalog) => void
  created?: (id: string) => void
  close?: () => void
  tools?: ReactNode
  selectionRef?: Ref<IdentitySelection>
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
  selectionRef,
  reset,
}: IdentityProps & { reset: () => void }) {
  const action = useEditorAction()
  const [id] = useState(() => identity?.id ?? crypto.randomUUID())
  const [original] = useState(identity)
  const [method, setMethod] = useState<Auth>(identity?.auth ?? "key")
  const [name, setName] = useState(identity?.name ?? "")
  const [keyValid, setKeyValid] = useState(identity?.auth === "key")
  const nameInput = useRef<HTMLInputElement>(null)
  const [dirty, setDirty] = useState(false)
  const [automatic, setAutomatic] = useState(identity?.automatic ?? false)
  const usedBy = catalog.hosts.filter((h) => h.auth === "identity" && h.identity === id)
  const embedded = !close
  const stale =
    original &&
    identity &&
    (Object.keys(identity) as (keyof Identity)[]).some((key) => original[key] !== identity[key])
  const canSave = !stale && (method !== "key" || keyValid) && (!embedded || dirty)
  const outdated = useRef(false)
  useLayoutEffect(() => {
    outdated.current = !!stale
    return () => {
      outdated.current = true
    }
  }, [stale])
  useEffect(() => {
    if (!dirty && stale && !action.busy) reset()
  }, [dirty, stale, action.busy, reset])
  // Switching rows uses the same validation, confirmations and conflict checks as Save.
  useImperativeHandle(selectionRef, () => ({
    async beforeSelect() {
      if (action.busy || action.prompt) return "blocked"
      if (!dirty) return "ready"
      const form = nameInput.current?.form
      if (!canSave || !form?.checkValidity()) return "invalid"
      const data = new FormData(form)
      let saved = false
      await action.run(async () => {
        saved = await submit(data)
      })
      return saved ? "ready" : "blocked"
    },
  }))

  async function submit(data: FormData) {
    if (stale) throw t("This identity changed while you were editing. Reload it before saving.")
    if (!canSave) return false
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
    if ([record.publicKey, record.agentKey].some((text) => /PRIVATE KEY-----/i.test(text ?? "")))
      throw t("Use only a public key in this field.")
    const replacing = identity && identity.auth !== method
    const pins = affectedIdentityPins(catalog, identity, record, !!secret)
    if (
      (replacing || pins.length) &&
      !(await action.ask({
        title: t(replacing ? "Replace the saved credential?" : "Review pinned servers"),
        body: (
          <>
            {replacing && <p>{t("Servers using this identity will use the new sign-in method.")}</p>}
            {pins.length > 0 && (
              <>
                <p>{t("Changes to credentials or automatic sign-in order may unpin these servers.")}</p>
                <div>{pins.map((host) => displayName(host)).join(", ")}</div>
              </>
            )}
          </>
        ),
        action: t(replacing ? "Replace" : "Save"),
        destructive: !!replacing,
      }))
    )
      return false
    const trustProxy = await authorize(action, record, identity, !!secret)
    if (trustProxy === null) return false
    // The catalog can change while a confirmation is on screen.
    if (outdated.current) throw t("This identity changed while you were editing. Reload it before saving.")
    const next = await edit("identity", record, secret, trustProxy)
    done(next)
    created?.(id)
    if (embedded) reset()
    return true
  }

  return (
    <EditorFrame
      title={t(identity ? "Edit Identity" : "New SSH Key")}
      action={action}
      embedded={embedded}
      confirmClose={!embedded}
      changed={() => setDirty(true)}
      close={close ?? reset}
      submit={async (data) => {
        await submit(data)
      }}
      footer={
        <>
          {(embedded || stale) && (
            <button type="button" className="border" disabled={!dirty || action.busy} onClick={reset}>
              {t(stale ? "Reload" : "Revert")}
            </button>
          )}
          <button className="primary" disabled={action.busy || !canSave}>
            {t(identity ? "Save" : method === "password" ? "Add Identity" : "Add Key")}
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
              <>
                <small>
                  {t("Used by")} · {usedBy.length}
                </small>
                <div>
                  {usedBy
                    .slice(0, 4)
                    .map((h) => displayName(h))
                    .join(", ")}
                </div>
                {usedBy.length > 4 && (
                  <details>
                    <summary>
                      <ChevronRight />
                      {t("{count} more servers").replace("{count}", String(usedBy.length - 4))}
                    </summary>
                    <div>
                      {usedBy
                        .slice(4)
                        .map((h) => displayName(h))
                        .join(", ")}
                    </div>
                  </details>
                )}
              </>
            )}
          </div>
          {tools}
        </div>
      )}
      <div className="editorPair identityDetails">
        <label>
          {t("Name")}
          <input
            name="name"
            ref={nameInput}
            value={name}
            placeholder={t(method === "password" ? "Password" : method === "key" ? "SSH key" : "SSH agent")}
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
          select={setMethod}
        />
      </div>
      <CredentialFields
        auth={method}
        identity
        original={identity}
        action={action}
        onKeyValidity={setKeyValid}
      />
      <label>
        {t("Username")}
        <input name="username" defaultValue={identity?.username} placeholder={t("Optional")} />
      </label>
      <CommentField value={identity?.comment} />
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
