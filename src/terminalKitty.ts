import type { IDisposable, Terminal } from "@xterm/xterm"

// Kitty transmits at most 4096 base64 characters per packet. Keep packet
// framing separate from the decoded image and bound both before allocating.
const maxPacket = 4096
const maxControl = 1024
const maxTransfer = 32 * 1024 * 1024
const maxPixels = 16_777_216
const maxSide = 8192

const defaults = {
  a: "t",
  d: "a",
  t: "d",
  f: 32,
  i: 0,
  I: 0,
  p: 0,
  q: 0,
  m: 0,
  s: 0,
  v: 0,
  c: 0,
  r: 0,
  C: 0,
  x: 0,
  y: 0,
  w: 0,
  h: 0,
  X: 0,
  Y: 0,
  z: 0,
  U: 0,
  P: 0,
  Q: 0,
  H: 0,
  V: 0,
}
export type KittyCommand = typeof defaults & { o?: string; e?: string }

export interface IndexedPixels {
  width: number
  height: number
  indices: Uint8ClampedArray
  close(): void
}

export type KittyPixels = ImageBitmap | IndexedPixels

interface Upload {
  command: KittyCommand
  chunks: Uint8Array<ArrayBuffer>[]
  size: number
}

interface PacketHandler {
  hook(): void
  put(data: Uint32Array, start: number, end: number): void
  unhook(success: boolean): boolean | Promise<boolean>
}

interface Parser {
  _transitions: { table: Uint8Array }
  currentState: number
  registerDcsHandler(id: { final: string }, handler: PacketHandler): IDisposable
}

export class ImageFailure extends Error {
  constructor(code: "EINVAL" | "ENOSPC" | "ENOTSUP" | "ENOENT" | "ENOPARENT" | "ECYCLE" | "ETOODEEP") {
    super(code)
  }
}

function parseCommand(control: string): KittyCommand {
  const options: Record<string, string | number> = {}
  for (const item of control ? control.split(",") : []) {
    const key = item[0]
    const value = item.slice(2)
    if (!/^[A-Za-z]=/.test(item) || key in options) throw new ImageFailure("EINVAL")
    if ("adtoe".includes(key)) {
      if (!/^[A-Za-z]$/.test(value)) throw new ImageFailure("EINVAL")
      options[key] = value
    } else {
      const signed = "zHV".includes(key)
      if (
        !/^-?\d{1,10}$/.test(value) ||
        +value < (signed ? -2147483648 : 0) ||
        +value > (signed ? 2147483647 : 0xffffffff)
      )
        throw new ImageFailure("EINVAL")
      options[key] = +value
    }
  }
  return { ...defaults, ...options }
}

function checkSize(width: number, height: number, limit: number) {
  if (!width || !height) throw new ImageFailure("EINVAL")
  if (width > maxSide || height > maxSide || width * height > maxPixels || width * height * 4 > limit) {
    throw new ImageFailure("ENOSPC")
  }
}

async function decode({ command, chunks, size }: Upload, limit: number): Promise<KittyPixels> {
  const { f, s, v, o } = command
  const png = f === 100
  if (!png) checkSize(s, v, limit)
  const expected = png ? Math.min(maxTransfer, limit + 65536) : s * v * (f / 8)
  if (!o && size > expected) throw new ImageFailure("EINVAL")
  let data = new Blob(chunks)
  if (o) {
    // Bound decompression while reading, before constructing an image or
    // accumulating a possibly much larger uncompressed response.
    const reader = data.stream().pipeThrough(new DecompressionStream("deflate")).getReader()
    let total = 0
    const parts: Uint8Array<ArrayBuffer>[] = []
    for (;;) {
      const { value, done } = await reader.read()
      if (done) break
      total += value.byteLength
      if (total > expected) {
        await reader.cancel()
        throw new ImageFailure("ENOSPC")
      }
      parts.push(value)
    }
    data = new Blob(parts)
  }
  if (png) {
    const header = new DataView(await data.slice(0, 24).arrayBuffer())
    if (
      header.byteLength !== 24 ||
      header.getUint32(0) !== 0x89504e47 ||
      header.getUint32(4) !== 0x0d0a1a0a ||
      header.getUint32(8) !== 13 ||
      header.getUint32(12) !== 0x49484452
    )
      throw new ImageFailure("EINVAL")
    checkSize(header.getUint32(16), header.getUint32(20), limit)
    return createImageBitmap(data.slice(0, data.size, "image/png"))
  }
  if (data.size !== expected) throw new ImageFailure("EINVAL")
  const bytes = new Uint8ClampedArray(await data.arrayBuffer())
  if (f === 8 || f === 16) {
    if (bytes.length + s * v * 4 > limit) throw new ImageFailure("ENOSPC")
    return { width: s, height: v, indices: bytes, close() {} }
  }
  const rgba = f === 32 ? bytes : new Uint8ClampedArray(s * v * 4)
  if (f !== 32) {
    for (let i = 0, j = 0; i < bytes.length; j += 4) {
      rgba[j] = bytes[i++]
      rgba[j + 1] = bytes[i++]
      rgba[j + 2] = bytes[i++]
      rgba[j + 3] = 255
    }
  }
  return createImageBitmap(new ImageData(rgba, s, v))
}

export function kittyProtocol(
  term: Terminal,
  limit: () => number,
  submit: (command: KittyCommand, bitmap?: KittyPixels) => void,
) {
  // xterm 6 ignores APC. Reuse its streaming DCS machinery for ESC _ on
  // this parser only, so partial writes, cancellation and async decodes
  // stay ordered with cursor motion. Leave the shared table untouched.
  const parser = (term as unknown as { _core: { _inputHandler: { _parser: Parser } } })._core._inputHandler
    ._parser
  const original = parser._transitions
  const table = original.table.slice()
  const escape = 1
  const apc = (escape << 8) | 0x5f
  const dcsHook = table[(9 << 8) | 0x5f]
  if (table[apc] !== 7 || dcsHook !== 0xcd) throw new Error("Unsupported xterm parser")
  table[apc] = dcsHook

  let packet: string | undefined
  let upload: Upload | undefined
  let generation = 0
  function resetSession() {
    generation++
    packet = undefined
    upload = undefined
  }
  function reply({ i, I, p, q }: KittyCommand, status: string, features = "") {
    if ((!i && !I) || q >= 2 || (q && status === "OK")) return
    // Only validated integer identifiers and fixed protocol tokens can
    // reach the PTY. Never echo image data or a browser exception.
    const ids = [i && `i=${i}`, I && `I=${I}`, p && `p=${p}`].filter(Boolean).join(",")
    term.input(`\x1b_G${ids}${features};${status}\x1b\\`, false)
  }
  async function finish(current: Upload, version: number) {
    const { command } = current
    let bitmap: KittyPixels | undefined
    try {
      bitmap = await decode(current, limit())
      if (version !== generation) return true
      checkSize(bitmap.width, bitmap.height, limit())
      if (command.a !== "q") {
        submit(command, bitmap)
        bitmap = undefined
      }
      reply(command, "OK")
    } catch (error) {
      if (version === generation) reply(command, error instanceof ImageFailure ? error.message : "EINVAL")
    } finally {
      bitmap?.close()
    }
    return true
  }

  const listener = parser.registerDcsHandler(
    { final: "_" },
    {
      hook() {
        packet = parser.currentState === escape ? "" : undefined
      },
      put(data, start, end) {
        if (packet === undefined) return
        if (packet.length + end - start > maxPacket + maxControl + 2) {
          upload = undefined
          packet = undefined
          return
        }
        for (let i = start; i < end; i++) {
          if (data[i] < 0x20 || data[i] > 0x7e) {
            packet = undefined
            upload = undefined
            return
          }
          packet += String.fromCharCode(data[i])
        }
      },
      unhook(success) {
        if (!success) upload = undefined
        if (!success || !packet?.startsWith("G")) return true
        const [control, payload = "", extra] = packet.slice(1).split(";")
        let command: KittyCommand | undefined
        try {
          if (control.length > maxControl) throw new ImageFailure("EINVAL")
          const next = parseCommand(control)
          if (next.a === "q" && next.e && next.i) {
            // Feature probes can be interleaved with a chunked transfer.
            const keys: Record<string, string> = {
              T: "fsvoxywhXYcrCUzPQHV",
              t: "fsvo",
              p: "xywhXYcrCUzPQHV",
              a: "srczv",
              f: "fsvoxycrzXY",
              c: "rcwhXYxyC",
              d: "dxyz",
            }
            let features = ""
            if (keys[next.e]) {
              features = ",e=" + next.e
              for (const key of keys[next.e]) {
                const value = next[key as keyof KittyCommand]
                if (!value || value === defaults[key as keyof typeof defaults]) continue
                if (key === "f" && ![8, 16, 24, 32, 100].includes(+value)) continue
                if (key === "o" && value !== "z") continue
                if ((key === "C" || key === "U") && value !== 1) continue
                features += `,${key}=${value}`
              }
            }
            reply({ ...next, p: 0 }, "OK", features)
            return true
          }
          const continuation =
            upload &&
            /(?:^|,)m=/.test(control) &&
            control
              .split(",")
              .every(
                (part) => part[0] === "m" || part[0] === "q" || (part === "a=f" && upload?.command.a === "f"),
              )
          if (!continuation) upload = undefined
          command = upload?.command ?? next
          if ((command.i && command.I) || next.m > 1 || next.q > 2 || extra !== undefined)
            throw new ImageFailure("EINVAL")
          if (command.t !== "d" || command.U > 1 || command.C > 1) throw new ImageFailure("ENOTSUP")
          if ("dpac".includes(command.a)) {
            submit(command)
            if (command.a === "p") reply(command, "OK")
            return true
          }
          if (
            !"tTqf".includes(command.a) ||
            ![8, 16, 24, 32, 100].includes(command.f) ||
            (command.o && command.o !== "z")
          )
            throw new ImageFailure("ENOTSUP")
          if (
            payload.length > maxPacket ||
            !/^[A-Za-z0-9+/]*={0,2}$/.test(payload) ||
            (next.m && (!payload || payload.length % 4 || payload.includes("=")))
          )
            throw new ImageFailure("EINVAL")
          if (command.f !== 100) checkSize(command.s, command.v, limit())
          if (!upload) upload = { command, chunks: [], size: 0 }
          if (next.q) command.q = next.q
          const raw = atob(payload)
          upload.size += raw.length
          // Account for PNG metadata and zlib framing, but don't let a tiny
          // screen budget keep a large unfinished upload alive indefinitely.
          const transferLimit = Math.min(maxTransfer, limit() + 65536)
          if (upload.size > transferLimit || upload.chunks.length >= 16_384) throw new ImageFailure("ENOSPC")
          const chunk = new Uint8Array(raw.length)
          for (let i = 0; i < raw.length; i++) chunk[i] = raw.charCodeAt(i)
          upload.chunks.push(chunk)
          if (next.m) return true
          const complete = upload
          upload = undefined
          return finish(complete, generation)
        } catch (error) {
          upload = undefined
          if (command) reply(command, error instanceof ImageFailure ? error.message : "EINVAL")
          return true
        }
      },
    },
  )
  parser._transitions = { table }
  return {
    resetSession,
    dispose() {
      resetSession()
      listener.dispose()
      parser._transitions = original
    },
  }
}
