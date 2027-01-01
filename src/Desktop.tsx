import { useEffect, useRef, useState, type PointerEvent } from "react"
import { Clipboard, Maximize, RotateCw } from "lucide-react"
import { call, stream, t } from "./api"
import type { Host, Protocol } from "./model"

type DesktopProps = {
  host: Host
  protocol: Protocol
  active: boolean
  onClose: () => void
}

type FrameStatus =
  | { kind: "ready"; width: number; height: number; name?: string }
  | { kind: "resize"; width: number; height: number }
  | { kind: "frame"; left: number; top: number; width: number; height: number; data: string }
  | {
      kind: "copy"
      source: { left: number; top: number; width: number; height: number }
      destination: { left: number; top: number }
    }
  | { kind: "clipboard"; text: string }

const keys: Record<string, number> = {
  Backspace: 0xff08,
  Tab: 0xff09,
  Enter: 0xff0d,
  Escape: 0xff1b,
  Delete: 0xffff,
  Home: 0xff50,
  End: 0xff57,
  PageUp: 0xff55,
  PageDown: 0xff56,
  ArrowLeft: 0xff51,
  ArrowUp: 0xff52,
  ArrowRight: 0xff53,
  ArrowDown: 0xff54,
  Insert: 0xff63,
  Shift: 0xffe1,
  Control: 0xffe3,
  Alt: 0xffe9,
  Meta: 0xffeb,
  F1: 0xffbe,
  F2: 0xffbf,
  F3: 0xffc0,
  F4: 0xffc1,
  F5: 0xffc2,
  F6: 0xffc3,
  F7: 0xffc4,
  F8: 0xffc5,
  F9: 0xffc6,
  F10: 0xffc7,
  F11: 0xffc8,
  F12: 0xffc9,
}

function keySym(key: string) {
  if (keys[key]) return keys[key]
  const codePoint = [...key][0]?.codePointAt(0)
  return codePoint && codePoint >= 0x20 ? codePoint : undefined
}

function decode(data: string) {
  const binary = atob(data)
  const bytes = new Uint8ClampedArray(binary.length)
  for (let index = 0; index < binary.length; index++) bytes[index] = binary.charCodeAt(index)
  return bytes
}

export function Desktop({ host, protocol, active, onClose }: DesktopProps) {
  const canvas = useRef<HTMLCanvasElement>(null)
  const contextRef = useRef<CanvasRenderingContext2D | null>(null)
  const session = useRef<string>("")
  const lastPoint = useRef({ x: 0, y: 0 })
  const buttonsRef = useRef(0)
  const pendingMove = useRef<{ buttons: number; x: number; y: number } | null>(null)
  const moveFrame = useRef(0)
  const [size, setSize] = useState({ width: 0, height: 0 })
  const [title, setTitle] = useState("")
  const [error, setError] = useState("")
  const [clipboard, setClipboard] = useState("")
  const [attempt, setAttempt] = useState(0)

  useEffect(() => {
    if (!active) return
    const id = crypto.randomUUID()
    session.current = id
    let current = true
    const release = () => releasePointer()
    window.addEventListener("blur", release)
    const onStatus = (value: string) => {
      if (!current) return
      let packet: FrameStatus
      try {
        packet = JSON.parse(value) as FrameStatus
      } catch {
        return
      }
      const surface = canvas.current
      if (!surface) return
      let context = contextRef.current
      if (!context || context.canvas !== surface) {
        context = surface.getContext("2d", { alpha: false })
        contextRef.current = context
      }
      if (!context) return
      if (packet.kind === "ready" || packet.kind === "resize") {
        const width = Math.max(1, Math.min(8192, packet.width))
        const height = Math.max(1, Math.min(8192, packet.height))
        if (surface.width !== width || surface.height !== height) {
          surface.width = width
          surface.height = height
          setSize({ width, height })
        }
        if (packet.kind === "ready" && packet.name) setTitle(packet.name)
      } else if (packet.kind === "frame") {
        const data = decode(packet.data)
        if (data.length !== packet.width * packet.height * 4) return
        context.putImageData(new ImageData(data, packet.width, packet.height), packet.left, packet.top)
      } else if (packet.kind === "copy") {
        const image = context.getImageData(
          packet.source.left,
          packet.source.top,
          packet.source.width,
          packet.source.height,
        )
        context.putImageData(image, packet.destination.left, packet.destination.top)
      } else if (packet.kind === "clipboard") {
        setClipboard(packet.text)
      }
    }
    setError("")
    const cancel = stream(
      "desktop_start",
      id,
      {
        host: host.id,
        protocol,
        width: canvas.current?.width || 1280,
        height: canvas.current?.height || 720,
      },
      (event) => {
        if (!current) return
        if (event.type === "status") onStatus(event.value)
        if (event.type === "end" && event.value) setError(event.value)
      },
    )
    return () => {
      current = false
      window.removeEventListener("blur", release)
      session.current = ""
      buttonsRef.current = 0
      if (moveFrame.current) {
        window.cancelAnimationFrame(moveFrame.current)
        moveFrame.current = 0
      }
      pendingMove.current = null
      cancel()
    }
  }, [active, attempt, host.id, protocol])

  function send(input: Record<string, unknown>) {
    const id = session.current
    if (!id) return
    void call("desktop_input", { id, input }).catch((reason) => {
      if (session.current === id) setError(String(reason))
    })
  }

  function releasePointer() {
    if (!buttonsRef.current) return
    buttonsRef.current = 0
    if (moveFrame.current) window.cancelAnimationFrame(moveFrame.current)
    moveFrame.current = 0
    pendingMove.current = null
    send({ kind: "pointer", buttons: 0, ...lastPoint.current })
  }

  function position(event: PointerEvent<HTMLCanvasElement>) {
    const surface = canvas.current
    if (!surface) return { x: 0, y: 0 }
    const rect = surface.getBoundingClientRect()
    // Full screen can leave margins around the fitted desktop.
    const scale = Math.min(rect.width / surface.width, rect.height / surface.height)
    const left = rect.left + (rect.width - surface.width * scale) / 2
    const top = rect.top + (rect.height - surface.height * scale) / 2
    return {
      x: Math.max(0, Math.min(surface.width - 1, Math.floor((event.clientX - left) / scale))),
      y: Math.max(0, Math.min(surface.height - 1, Math.floor((event.clientY - top) / scale))),
    }
  }

  function pointer(event: PointerEvent<HTMLCanvasElement>, nextButtons = buttonsRef.current, immediate = true) {
    const point = position(event)
    lastPoint.current = point
    if (immediate) {
      if (moveFrame.current) {
        window.cancelAnimationFrame(moveFrame.current)
        moveFrame.current = 0
      }
      pendingMove.current = null
      send({ kind: "pointer", buttons: nextButtons, ...point })
      return
    }
    // Coalesce high-frequency pointer moves to one IPC message per display frame.
    pendingMove.current = { buttons: nextButtons, ...point }
    if (!moveFrame.current) {
      moveFrame.current = window.requestAnimationFrame(() => {
        moveFrame.current = 0
        const latest = pendingMove.current
        pendingMove.current = null
        if (latest) send({ kind: "pointer", ...latest })
      })
    }
  }

  async function sendClipboard() {
    const text = await navigator.clipboard.readText().catch(() => clipboard)
    send({ kind: "clipboard", text })
  }

  return (
    <section className="desktopRoute" aria-label={t("Desktop") }>
      <header className="desktopToolbar">
        <strong>{title || host.name}</strong>
        <span className="grow" />
        {clipboard && <span className="desktopClipboard" title={clipboard}>{t("Clipboard received")}</span>}
        {protocol === "vnc" && <button className="icon" title={t("Send Clipboard")} onClick={() => void sendClipboard()}><Clipboard /></button>}
        <button className="icon" title={t("Reconnect")} onClick={() => setAttempt((value) => value + 1)}><RotateCw /></button>
        <button className="icon" title={t("Full Screen")} onClick={() => void canvas.current?.requestFullscreen()}><Maximize /></button>
      </header>
      <div className="desktopSurface">
        {error ? (
          <div className="empty">
            <strong>{protocol.toUpperCase()} {t("Desktop session failed")}</strong>
            <span>{error}</span>
            <button className="border" onClick={onClose}>{t("Close Desktop")}</button>
          </div>
        ) : (
          <canvas
            ref={canvas}
            tabIndex={0}
            style={size.height ? { width: "min(100%, 1600px, " + (100 * size.width / size.height) + "cqh)" } : undefined}
            onLostPointerCapture={releasePointer}
            onPointerCancel={releasePointer}
            onBlur={releasePointer}
            width={size.width || 1280}
            height={size.height || 720}
            onKeyDown={(event) => {
              const key = keySym(event.key)
              if (key) {
                event.preventDefault()
                send({ kind: "key", down: true, key })
              }
            }}
            onKeyUp={(event) => {
              const key = keySym(event.key)
              if (key) {
                event.preventDefault()
                send({ kind: "key", down: false, key })
              }
            }}
            onPointerMove={(event) => pointer(event, buttonsRef.current, false)}
            onPointerDown={(event) => {
              event.currentTarget.setPointerCapture(event.pointerId)
              const next = buttonsRef.current | (1 << event.button)
              buttonsRef.current = next
              pointer(event, next, true)
              event.currentTarget.focus()
            }}
            onPointerUp={(event) => {
              const next = buttonsRef.current & ~(1 << event.button)
              buttonsRef.current = next
              pointer(event, next, true)
            }}
            onContextMenu={(event) => event.preventDefault()}
          />
        )}
      </div>
    </section>
  )
}
