import type { Terminal } from "@xterm/xterm"
import { ImageAddon } from "@xterm/addon-image"
import { UnicodeGraphemesAddon } from "@xterm/addon-unicode-graphemes"
import { WebLinksAddon } from "@xterm/addon-web-links"
import { openUrl, t } from "./api"
import { terminalAppearance } from "./terminalAppearance"
import { terminalClipboard, type ClipboardHooks } from "./terminalCopy"
import { handleTerminalKey, trackTerminalPrompts } from "./terminalKeyboard"
import { terminalProtocols } from "./terminalProtocols"
import { httpLink, limit, scrollMultipliers, type TerminalPreferences } from "./terminalRules"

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
  let images: ImageAddon | undefined
  let links: WebLinksAddon | undefined
  let hovered = ""
  let linkRequest = 0
  let multipliers = scrollMultipliers(prefs.terminal["mouse-scroll-multiplier"])
  const clipboard = hooks.preview ? undefined : terminalClipboard(term, root, () => prefs, hooks)
  const protocols = hooks.preview ? undefined : terminalProtocols(term, hooks.onTitle)
  const prompts = hooks.preview ? undefined : trackTerminalPrompts(term)

  function leave() {
    hovered = ""
    term.element?.removeAttribute("title")
  }
  function hover(_event: MouseEvent, target: string) {
    if (prefs.terminal["link-url"] === "false") return
    hovered = httpLink(target) || ""
    if (hovered && term.element) term.element.title = hovered
  }
  async function follow(event: MouseEvent, target: string, explicit: boolean) {
    if (
      disposed ||
      hooks.preview ||
      prefs.terminal["link-url"] === "false" ||
      !(event.ctrlKey || event.metaKey) ||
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
      links?.dispose()
      links = undefined
      leave()
    } else if (!links) {
      links = new WebLinksAddon((event, uri) => void follow(event, uri, false), { hover, leave })
      term.loadAddon(links)
    }

    // xterm's image cache measures decimal MB and accepts 0.5 to 1000 MB.
    // Unregister its protocol handlers entirely when storage is disabled.
    const bytes = limit(config["image-storage-limit"], 320_000_000, 0, 1_000_000_000)
    if (bytes < 500_000) {
      images?.dispose()
      images = undefined
    } else if (images) {
      images.storageLimit = bytes / 1_000_000
    } else {
      try {
        images = new ImageAddon({
          storageLimit: bytes / 1_000_000,
          enableSizeReports: false,
        })
        term.loadAddon(images)
      } catch {
        images?.dispose()
        images = undefined
        hooks.onError?.(t("Terminal image support is unavailable."))
      }
    }
  }

  if (clipboard && protocols) {
    const commands = {
      action: hooks.action,
      paste: () => clipboard.paste(),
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
    root.addEventListener(
      "wheel",
      (event) => {
        // Change sensitivity before the viewport or a mouse-aware program
        // consumes the event. Trackpads normally report pixel deltas.
        const precision = event.deltaMode === WheelEvent.DOM_DELTA_PIXEL && Math.abs(event.deltaY) < 100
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
    prefs = next
    multipliers = scrollMultipliers(prefs.terminal["mouse-scroll-multiplier"])
    recolor()
    protocols?.update(prefs.terminal)
    updateAddons()
  }
  update(initial)
  return {
    update,
    paste: (text?: string) => clipboard?.paste(text) ?? Promise.resolve(),
    copy: () => clipboard?.copy() ?? Promise.resolve(),
    cancelPending(disconnected = true) {
      linkRequest++
      clipboard?.cancelPending(disconnected)
      if (disconnected) protocols?.disconnect()
    },
    dispose() {
      if (disposed) return
      disposed = true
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
