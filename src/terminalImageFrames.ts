import { ImageFailure, type KittyCommand, type KittyPixels } from "./terminalKitty"

type Color = { rgba: number }
export interface TerminalPalette {
  ansi: Color[]
  background: Color
  foreground: Color
  selectionBackgroundOpaque: Color
  selectionForeground?: Color
  cursor: Color
  cursorAccent: Color
}

type Source = ImageBitmap | HTMLCanvasElement
type Frame = { pixels: Source; gap: number }

function release(pixels: Source) {
  if ("close" in pixels) pixels.close()
  else pixels.width = 0
}

function canvasFor(doc: Document, { width, height }: { width: number; height: number }) {
  const canvas = doc.createElement("canvas")
  canvas.width = width
  canvas.height = height
  const ctx = canvas.getContext("2d")
  if (!ctx) throw new ImageFailure("ENOSPC")
  return ctx
}

// Retain the indices so palette changes also recolor existing graphics.
export function colorize(indices: Uint8ClampedArray, data: Uint8ClampedArray, theme: TerminalPalette) {
  const palette = theme.ansi.slice(0, 248)
  palette.push(
    theme.background,
    theme.foreground,
    theme.selectionBackgroundOpaque,
    theme.selectionForeground ?? theme.background,
    theme.cursor,
    theme.cursorAccent,
    theme.foreground,
    theme.foreground,
  )
  const transparent = indices.length * 2 === data.length
  for (let i = 0, j = 0; i < indices.length; j += 4) {
    const color = palette[indices[i++]].rgba
    data[j] = color >>> 24
    data[j + 1] = (color >>> 16) & 255
    data[j + 2] = (color >>> 8) & 255
    data[j + 3] = transparent ? indices[i++] : 255
  }
}

export function imageFrames(root: KittyPixels) {
  const frames: Frame[] = []
  const { width, height } = root
  const indices = "indices" in root ? root.indices : undefined
  if (!("indices" in root)) frames.push({ pixels: root, gap: 0 })
  let paletteVersion = -1
  let current = 0
  let mode = 1
  let loops = 0
  let remaining = 0
  let next = 0

  function frame(number: number) {
    const item = frames[number - 1]
    if (!item) throw new ImageFailure("ENOENT")
    return item
  }

  function control({ r, c, s, z, v }: KittyCommand) {
    if (indices) throw new ImageFailure("ENOTSUP")
    if (s > 3) throw new ImageFailure("EINVAL")
    if (c) frame(c)
    if (r && z) frame(r).gap = Math.max(0, z)
    if (c) current = c - 1
    if (v) loops = remaining = v - 1
    if (s) {
      mode = s
      if (s === 1) remaining = loops
    }
    next = 0
  }

  function edit(command: KittyCommand, bitmap: KittyPixels | undefined, doc?: Document) {
    if (indices || (bitmap && "indices" in bitmap)) throw new ImageFailure("ENOTSUP")
    const { a, r, c, x, y, X, Y, C, z } = command
    if (a === "d") {
      const index = (r || current + 1) - 1
      release(frame(index + 1).pixels)
      frames.splice(index, 1)
      if (current >= index && current) current--
      next = 0
      return
    }
    const compose = a === "c"
    const target = compose ? c : r
    const base = compose ? frame(c) : target || c ? frame(target || c) : undefined
    const source = compose ? frame(r).pixels : bitmap
    if (!source) throw new ImageFailure("EINVAL")
    const sx = compose ? X : 0
    const sy = compose ? Y : 0
    const w = compose ? command.w || width : source.width
    const h = compose ? command.h || height : source.height
    if (
      x + w > width ||
      y + h > height ||
      sx + w > width ||
      sy + h > height ||
      (compose && r === c && Math.abs(sx - x) < w && Math.abs(sy - y) < h)
    )
      throw new ImageFailure("EINVAL")
    // Preserve full-frame bitmaps directly when no blending is needed.
    let pixels: Source
    if (bitmap && w === width && h === height && (X || (!base && !Y))) {
      pixels = bitmap
    } else {
      if (!doc) throw new ImageFailure("ENOTSUP")
      const context = canvasFor(doc, rootSize)
      if (base) context.drawImage(base.pixels, 0, 0)
      else if (Y) {
        context.fillStyle = "#" + Y.toString(16).padStart(8, "0")
        context.fillRect(0, 0, width, height)
      }
      if (compose ? C : X) context.clearRect(x, y, w, h)
      context.drawImage(source, sx, sy, w, h, x, y, w, h)
      bitmap?.close()
      pixels = context.canvas
    }
    if (target) {
      const item = frame(target)
      release(item.pixels)
      item.pixels = pixels
      if (!compose && z) item.gap = Math.max(0, z)
    } else {
      frames.push({ pixels, gap: Math.max(0, z || 40) })
    }
  }
  const rootSize = { width, height }

  // Advance only a visible animation. A single shared wakeup in the renderer
  // prevents many tiny frames or zero-duration loops from flooding the UI.
  function tick(now: number) {
    if (mode === 1 || frames.length < 2) return Infinity
    if (!next) next = now + frames[current].gap
    for (let n = 0; n < frames.length && now >= next; n++) {
      if (current + 1 === frames.length) {
        if (mode === 2) return Infinity
        if (loops && --remaining === 0) {
          mode = 1
          remaining = loops
          return Infinity
        }
        current = 0
      } else current++
      next = now + frames[current].gap
    }
    return next > now ? next : Infinity
  }

  return {
    width,
    height,
    control,
    edit,
    tick,
    count: () => Math.max(1, frames.length),
    size: () => Math.max(1, frames.length) * width * height * 4 + (indices?.length ?? 0),
    stop() {
      mode = 1
      next = 0
    },
    source(doc: Document, palette: TerminalPalette | undefined, version: number) {
      if (indices && version !== paletteVersion) {
        if (!palette) return
        const ctx = canvasFor(doc, rootSize)
        const image = ctx.createImageData(width, height)
        colorize(indices, image.data, palette)
        ctx.putImageData(image, 0, 0)
        if (frames.length) release(frames[0].pixels)
        frames[0] = { pixels: ctx.canvas, gap: 0 }
        paletteVersion = version
      }
      return frames[current]?.pixels
    },
    close() {
      for (const { pixels } of frames) release(pixels)
      frames.length = 0
    },
  }
}
