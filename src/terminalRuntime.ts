import type { ILink, Terminal } from "@xterm/xterm"
import { terminalImages } from "./terminalImages"
import { UnicodeGraphemesAddon } from "@xterm/addon-unicode-graphemes"
import { WebLinksAddon } from "@xterm/addon-web-links"
import { openUrl, t } from "./api"
import { terminalAppearance } from "./terminalAppearance"
import { terminalClipboard, type ClipboardHooks } from "./terminalCopy"
import { cancelTerminalKeys, handleTerminalKey, macKeyboard, trackTerminalPrompts } from "./terminalKeyboard"
import { terminalProtocols } from "./terminalProtocols"
import { httpLink, limit, linkModifier, scrollMultipliers, wheelClassifier, type TerminalPreferences } from "./terminalRules"

export { terminalOptions } from "./terminalAppearance"

interface RuntimeHooks extends ClipboardHooks {
  fit: () => void
  preview?: boolean
  onTitle?: (name: string) => void
  action?: (name: string) => boolean
  confirmLink?: (url: string) => Promise<boolean>
}

export function attachTerminalRuntime(
  term: Terminal,
  root: HTMLElement,
  initial: TerminalPreferences,
  hooks: RuntimeHooks,
) {
  const appearance = terminalAppearance(term, root, hooks.fit)
  const media = matchMedia("(prefers-color-scheme: dark)")
  const events = new AbortController()
  const unicode = new UnicodeGraphemesAddon()
  term.loadAddon(unicode)
  let prefs = initial
  let disposed = false
  let images: ReturnType<typeof terminalImages> | undefined
  let links: WebLinksAddon | undefined
  let candidate = ""
  let hovered = ""
  let linkRequest = 0
  let multipliers = scrollMultipliers(prefs.terminal["mouse-scroll-multiplier"])
  const precisionWheel = wheelClassifier()
  const protocols = hooks.preview ? undefined : terminalProtocols(term, hooks.onTitle)
  const clipboard = protocols ? terminalClipboard(term, root, () => prefs, hooks, protocols.mouseOff) : undefined
  const prompts = hooks.preview ? undefined : trackTerminalPrompts(term)

  function leave() {
    candidate = ""
    hovered = ""
    term.element?.removeAttribute("title")
  }
  function updateLink(event?: MouseEvent | KeyboardEvent) {
    const active = event && linkModifier(event, macKeyboard) && prefs.terminal["link-url"] !== "false"
    hovered = active ? candidate : ""
    if (hovered && term.element) term.element.title = hovered
    else term.element?.removeAttribute("title")
    // xterm installs the link's decoration setters after calling hover.
    type LinkCore = { linkifier?: { currentLink?: { link: ILink } } }
    const decorations = (term as unknown as { _core?: LinkCore })._core?.linkifier?.currentLink?.link.decorations
    if (decorations) {
      decorations.underline = !!hovered
      decorations.pointerCursor = !!hovered
    }
  }
  function hover(event: MouseEvent, target: string) {
    candidate = httpLink(target) || ""
    queueMicrotask(() => {
      if (!disposed) updateLink(event)
    })
  }
  async function follow(event: MouseEvent, target: string, explicit: boolean) {
    if (
      disposed ||
      hooks.preview ||
      prefs.terminal["link-url"] === "false" ||
      !linkModifier(event, macKeyboard) ||
      event.button !== 0
    )
      return
    const url = httpLink(target)
    if (!url) return
    event.preventDefault()
    const id = ++linkRequest
    try {
      // An OSC 8 label can disguise an unrelated destination.
      if (explicit && !(await hooks.confirmLink?.(url))) return
      if (!disposed && id === linkRequest) await openUrl(url)
    } catch {
      if (!disposed) hooks.onError?.(t("Could not open the web link."))
    }
  }
  term.options.linkHandler = {
    activate: (event, uri) => void follow(event, uri, true),
    hover,
    leave,
  }

  function updateAddons() {
    const config = prefs.terminal
    if (hooks.preview) {
      term.options.disableStdin = true
      term.unicode.activeVersion = config["grapheme-width-method"] === "legacy" ? "15" : "15-graphemes"
      return
    }
    if (config["link-url"] === "false") {
      linkRequest++
      links?.dispose()
      links = undefined
      updateLink()
      leave()
    } else if (!links) {
      links = new WebLinksAddon((event, uri) => void follow(event, uri, false), { hover, leave })
      term.loadAddon(links)
    }

    // Zero disables every graphics protocol, including capability replies.
    const bytes = Math.floor(limit(config["image-storage-limit"], 320_000_000, 0, 0xffff_ffff))
    if (!bytes) {
      images?.dispose()
      images = undefined
    } else if (images) {
      images.setLimit(bytes)
    } else {
      try {
        images = terminalImages(term, bytes)
      } catch {
        hooks.onError?.(t("Terminal image support is unavailable."))
      }
    }
  }

  if (clipboard && protocols) {
    const target = root.ownerDocument
    for (const type of ["keydown", "keyup", "mousemove"] as const) {
      target.addEventListener(type, (event) => {
        if (candidate && !!hovered !== linkModifier(event, macKeyboard)) updateLink(event)
      }, { capture: true, signal: events.signal })
    }
    target.defaultView?.addEventListener("blur", () => updateLink(), { signal: events.signal })
    const commands = {
      action: hooks.action,
      paste: () => clipboard.paste(),
      pasteText: clipboard.paste,
      copy: clipboard.copy,
      pasteSelection: clipboard.pasteSelection,
      canPasteSelection: clipboard.canPasteSelection,
      copyTitle: () => void clipboard.write(protocols.title()),
      canCopyTitle: () => !!protocols.title(),
      copyLink: () => void clipboard.write(hovered),
      canCopyLink: () => !!hovered,
      toggleMouse: protocols.toggleMouse,
      toggleReadonly: protocols.toggleReadonly,
    }
    term.attachCustomKeyEventHandler((event) => handleTerminalKey(term, event, prefs.terminal, commands))
    for (const name of ["pointerdown", "focusout", "compositionstart"]) {
      root.addEventListener(name, () => cancelTerminalKeys(term), { capture: true, signal: events.signal })
    }
    root.addEventListener(
      "wheel",
      (event) => {
        // Change sensitivity before the viewport or a mouse-aware program
        // consumes the event. Trackpads normally report pixel deltas.
        const precision = precisionWheel(event)
        term.options.scrollSensitivity = precision ? multipliers.precision : multipliers.discrete
        if (protocols.mouseOff() && term.modes.mouseTrackingMode !== "none") {
          event.preventDefault()
          event.stopImmediatePropagation()
          term.scrollLines(Math.sign(event.deltaY) * Math.max(1, Math.round(term.options.scrollSensitivity)))
        }
      },
      { capture: true, passive: false, signal: events.signal },
    )
  }

  function recolor() {
    if (!disposed) appearance.update(prefs)
  }
  const themeChanges = new MutationObserver(recolor)
  themeChanges.observe(root.ownerDocument.documentElement, {
    attributes: true,
    attributeFilter: ["data-theme"],
  })
  media.addEventListener("change", recolor)
  function update(next: TerminalPreferences) {
    if (disposed) return
    if (prefs.terminal.keybind !== next.terminal.keybind) cancelTerminalKeys(term)
    prefs = next
    multipliers = scrollMultipliers(prefs.terminal["mouse-scroll-multiplier"])
    recolor()
    protocols?.update(prefs.terminal)
    updateAddons()
  }
  update(initial)
  return {
    update,
    paste: (text?: string, insertOnly = false) => clipboard?.paste(text, insertOnly) ?? Promise.resolve(),
    copy: () => clipboard?.copy() ?? Promise.resolve(),
    cancelPending(disconnected = true) {
      linkRequest++
      cancelTerminalKeys(term)
      clipboard?.cancelPending(disconnected)
      if (disconnected) protocols?.disconnect()
    },
    reconnect() {
      images?.resetSession()
      protocols?.reconnect()
      clipboard?.reconnect()
    },
    dispose() {
      if (disposed) return
      disposed = true
      cancelTerminalKeys(term)
      events.abort()
      themeChanges.disconnect()
      media.removeEventListener("change", recolor)
      clipboard?.dispose()
      protocols?.dispose()
      prompts?.dispose()
      appearance.dispose()
      unicode.dispose()
      links?.dispose()
      images?.dispose()
      term.attachCustomKeyEventHandler(() => true)
      term.options.linkHandler = null
    },
  }
}
