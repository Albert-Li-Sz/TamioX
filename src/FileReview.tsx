import { useEffect, useRef, useState } from "react"
import { call, t } from "./api"
import { Modal } from "./EditorFrame"
import { Environment } from "./Environment"
import { changes, compareEntries, decoded } from "./fileReviewModel"
import type { FileEntry, FileLocation, Listing, FileSource } from "./fileOperations"
import "./fileReview.css"

function Highlight({ text }: { text: string }) {
  // Bound the preview DOM and keep untrusted server text in React text nodes.
  const parts = text.split(/("(?:[^"\\\n]|\\.)*"|'[^'\n]*'|#[^\n]*|\/\/[^\n]*|\b(?:true|false|null|if|then|fi|else|elif|for|do|done|return|function|export|import|const|let|def|class|while|in|from|try|except)\b|\b\d+(?:\.\d+)?\b)/g)
  return <pre>{parts.map((part, i) => i % 2
    ? <span key={i} className={/^("|')/.test(part) ? "wbString" : /^(#|\/)/.test(part) ? "wbComment" : "wbToken"}>{part}</span>
    : part)}</pre>
}

type TextFile = { revision: string; text: string }

export function RemoteText({ folder, entry, close }: {
  folder: FileLocation; entry: FileEntry; close: (saved?: boolean) => void
}) {
  const [doc, setDoc] = useState<TextFile>()
  const [text, change] = useState("")
  const [busy, wait] = useState(true)
  const [error, fail] = useState("")
  const [query, search] = useState("")
  const [preview, toggle] = useState(false)
  const [copyName, as] = useState<string>()
  const [review, show] = useState(false)
  const [discard, warn] = useState(false)
  const editor = useRef<HTMLTextAreaElement>(null)
  const format = decoded(doc?.text ?? "")
  const dirty = !!doc && text !== format.value
  const diff = review && changes(format.value, text)
  function leave() {
    if (busy) return
    if (review) { as(undefined); show(false) }
    else if (dirty) warn(true)
    else close()
  }
  async function load(revision: string) {
    wait(true)
    fail("")
    try {
      const value = await call<TextFile>("sftp_document", { folder, name: entry.name, revision })
      as(undefined)
      toggle(false)
      setDoc(value)
      change(decoded(value.text).value)
      show(false)
    } catch (e) { fail(t(String(e))) }
    finally { wait(false) }
  }
  useEffect(() => { void load(entry.version) }, [])
  async function save() {
    if (!doc || busy || !review) return
    wait(true)
    fail("")
    try {
      await call("sftp_document", { folder, name: copyName ?? entry.name, revision: copyName === undefined ? doc.revision : "",
        text: format.bom + text.replaceAll("\n", format.line) })
      close(true)
    } catch (e) { fail(t(String(e))); wait(false) }
  }
  function find() {
    const el = editor.current
    if (!el || !query) return
    let pos = text.indexOf(query, el.selectionEnd)
    if (pos < 0) pos = text.indexOf(query)
    if (pos >= 0) { el.focus(); el.setSelectionRange(pos, pos + query.length) }
  }
  return <Modal title={entry.name} className="remoteText" wide close={busy ? undefined : leave}>
    <div className="sheetBody" data-guard-edit={busy || dirty || undefined}>
      <div className="wbLine"><Environment id={folder.host ?? undefined} /><bdi>{folder.path}</bdi>
        {doc && <small>UTF-8{format.bom ? " BOM" : ""} · {format.line === "\n" ? "LF" : "CRLF"}</small>}</div>
      {busy && <p>{t("Please wait…")}</p>}
      {error && <p className="danger" role="alert">{error}</p>}
      {doc && (diff ? <>
        <strong>{t("Changes from line")} {diff.line}</strong>
        {copyName !== undefined && <label className="wbLine">{t("Save as")}
          <input autoFocus value={copyName} maxLength={255} placeholder={t("New file name")} onChange={e => as(e.target.value)}/>
          <small>{t("Creates a new file in this folder.")}</small></label>}
        <pre><del>{diff.removed.join("\n")}</del><ins>{diff.added.join("\n")}</ins></pre>
      </> : <>
        <div className="wbLine"><input aria-label={t("Search")} placeholder={t("Search")} value={query}
          onChange={e => search(e.target.value)} onKeyDown={e => { if (e.key === "Enter") find() }}/>
          {text.length <= 65536 && <button className="border" onClick={() => toggle(!preview)}>{t(preview ? "Edit" : "Syntax preview")}</button>}
          <button className="border" onClick={find} disabled={preview || !query || !text.includes(query)}>{t("Find next")}</button></div>
        {preview ? <Highlight text={text}/> : <textarea ref={editor} aria-label={entry.name} spellCheck={false} autoCorrect="off"
          autoCapitalize="off" value={text} readOnly={busy} onChange={e => change(e.target.value)} />}
      </>)}
    </div>
    <footer>
      <button className="border" disabled={busy} onClick={leave}>{t(review ? "Back" : "Close")}</button>
      {error && <button className="border" disabled={busy} onClick={() => dirty ? warn(true) : void load("")}>{t("Reload")}</button>}
      {review && <button className="border" disabled={busy} onClick={() => as(copyName === undefined ? "" : undefined)}>
        {t(copyName === undefined ? "Save as" : "Use original name")}</button>}
      <button className="primary" disabled={!dirty || busy || (copyName !== undefined &&
        (!copyName.trim() || copyName === entry.name || [".", ".."].includes(copyName) || copyName.includes("/")))} onClick={() => review ? void save() : show(true)}>
        {t(review ? (copyName === undefined ? "Save" : "Create") : "Review changes")}</button>
    </footer>
    {discard && <Modal title={t("Discard your edits?")} close={() => warn(false)}>
      <footer><button className="border" onClick={() => warn(false)}>{t("Cancel")}</button>
        {error && <button className="border" onClick={() => { warn(false); void load("") }}>{t("Discard and reload")}</button>}
        <button className="border danger" onClick={() => close()}>{t("Discard")}</button></footer>
    </Modal>}
  </Modal>
}

type Side = { folder: FileLocation; listing: Listing; title: string }
export function Comparison({ left, right, copy, close }: {
  left: Side; right: Side; close: () => void; copy: (sources: FileSource[], to: FileLocation) => void
}) {
  const [reverse, flip] = useState(false)
  const [checking, check] = useState("")
  const [results, setResults] = useState(new Map<string, string>())
  const [selected, pick] = useState(new Set<string>())
  const [from, to] = reverse ? [right, left] : [left, right]
  const rows = compareEntries(from.listing.entries, to.listing.entries, !!to.listing.caseSensitive,
    !to.folder.host && navigator.platform.startsWith("Win"))
  const sources = rows.filter(r => !r.blocked && selected.has(r.entry.name)).map(r => ({ entry: r.entry, from: from.folder }))
  const canHash = [from, to].every(({ folder }) => !folder.host || (folder.protocol ?? "ssh") === "ssh")
  async function compare(name: string, source: string, target: string) {
    if (checking) return
    check(name)
    try {
      const equal = await call<boolean>("compare_file_contents", { from: from.folder, to: to.folder, name, source, target })
      setResults(old => new Map(old).set(name, t(equal ? "Identical content" : "Different content")))
    } catch (e) { setResults(old => new Map(old).set(name, t(String(e)))) }
    finally { check("") }
  }
  return <Modal title={t("Compare folders")} wide className="remoteText" close={close}>
    <div className="sheetBody">
      <div>{from.title} · <bdi>{from.folder.path}</bdi> → {to.title} · <bdi>{to.folder.path}</bdi></div>
      <small>{t("Top-level items by size and time. Reverse direction to see the other side. Nothing will be deleted.")}</small>
      {rows.map(({ entry, target, blocked, reason }) => <div className="wbLine" key={entry.name}>
        <label className="wbLine wbChoice" style={{ flex: 1, minWidth: 0 }}>
        <input type="checkbox" disabled={blocked} checked={selected.has(entry.name)} onChange={() => {
          const next = new Set(selected)
          if (next.has(entry.name)) next.delete(entry.name)
          else next.add(entry.name)
          pick(next)
        }}/>
        <bdi>{entry.name}{entry.dir && "/"}</bdi><small>{results.get(entry.name) ?? t(reason)}</small></label>
        {canHash && !blocked && !entry.dir && target && entry.size === target.size &&
          <button className="border" disabled={!!checking || entry.size > 67108864}
            title={t("Content comparison supports files up to 64 MiB.")}
            onClick={() => void compare(entry.name, entry.version, target.version)}>
            {checking === entry.name ? t("Checking…") : "SHA-256"}</button>}
      </div>)}
    </div>
    <footer>
      <button className="border" disabled={!!checking} onClick={() => { flip(!reverse); pick(new Set()); setResults(new Map()) }}>{t("Reverse direction")}</button>
      <button className="primary" disabled={!!checking || !sources.length} onClick={() => copy(sources, to.folder)}>{t("Copy selected")} · {sources.length}</button>
    </footer>
  </Modal>
}
