import { ImageAddon } from "@xterm/addon-image"
import type { IDisposable, IMarker, Terminal } from "@xterm/xterm"
import { ImageFailure, kittyProtocol, type KittyCommand, type KittyPixels } from "./terminalKitty"
import { imageFrames, type TerminalPalette } from "./terminalImageFrames"
import { hideImageGlyphs, imageCells, type CellRun } from "./terminalImageCells"

// xterm 6 and addon-image 0.9 don't expose cursor movement, cell metrics,
// or screen-specific image ownership through their public APIs.
interface ImageCore {
  buffer: { x: number }
  _inputHandler: { lineFeed(): void }
  _renderService?: { dimensions: { css: { cell: { width: number; height: number } } } }
  _themeService?: { colors: TerminalPalette; onChangeColors(listener: () => void): IDisposable }
}

type Pixels = HTMLCanvasElement | ImageBitmap
interface AddonStorage {
  _pixelLimit: number
  _lastId: number
  _images: Map<number, { orig: Pixels; actual: Pixels; marker: IMarker }>
  addImage(image: Pixels): void
}

interface ImageEntry {
  size(): number
  remove(): void
}

interface KittyImage extends ImageEntry {
  id: number
  number: number
  bitmap: ReturnType<typeof imageFrames>
}

interface Placement {
  image: KittyImage
  marker?: IMarker
  parent?: Placement
  command: KittyCommand
  column: number
  columns: number
  rows: number
  anchor: number
  lastLine: number
}

function position(item: Placement): { row: number; column: number } {
  if (item.parent) {
    const parent = position(item.parent)
    return { row: parent.row + item.command.V, column: parent.column + item.command.H }
  }
  return { row: item.marker ? item.marker.line - item.anchor : item.lastLine, column: item.column }
}

function screenStorage() {
  return {
    cache: new Set<ImageEntry>(),
    images: new Set<KittyImage>(),
    placements: new Set<Placement>(),
  }
}
type ScreenStorage = ReturnType<typeof screenStorage>

function bytes(image: Pixels) {
  return image.width * image.height * 4
}

function crop(image: KittyImage, { x, y, w, h }: KittyCommand) {
  const width = Math.min(w || image.bitmap.width, image.bitmap.width - x)
  const height = Math.min(h || image.bitmap.height, image.bitmap.height - y)
  if (width < 1 || height < 1) throw new ImageFailure("EINVAL")
  return { width, height }
}

export function terminalImages(term: Terminal, initialLimit: number) {
  const core = (term as unknown as { _core: ImageCore })._core
  const screens = { normal: screenStorage(), alternate: screenStorage() }
  const active = () => screens[term.buffer.active.type]
  const layers = new Map<boolean, HTMLCanvasElement>()
  let limit = initialLimit
  let nextId = 1
  let disposed = false
  let dirty = false
  let lastFrame = ""
  let paletteVersion = 0
  let wakeup: ReturnType<typeof setTimeout> | undefined

  function invalidate() {
    if (!dirty && !disposed) term.refresh(0, term.rows - 1)
    dirty = true
  }

  // Both addon formats and Kitty draw from the same per-screen FIFO.
  // Also cap entry and placement counts for streams of one-pixel images.
  function reserve(screen: ScreenStorage, incoming = 0) {
    if (disposed || incoming > limit) throw new ImageFailure("ENOSPC")
    let used = incoming
    for (const entry of screen.cache) used += entry.size()
    for (const entry of screen.cache) {
      if (used <= limit && screen.cache.size + Number(incoming > 0) <= 1024) break
      const count = screen.cache.size
      used -= entry.size()
      entry.remove()
      // Evicting a parent may also release several child images.
      if (screen.cache.size < count - 1) {
        used = incoming
        for (const remaining of screen.cache) used += remaining.size()
      }
      invalidate()
    }
  }

  function cellSize() {
    const cell = core._renderService?.dimensions.css.cell
    return cell?.width && cell.height ? cell : { width: 7, height: 14 }
  }

  function render() {
    if (disposed) return
    const screen = active()
    const { width, height } = cellSize()
    const top = term.buffer.active.viewportY
    const frame = [term.buffer.active.type, top, term.cols, term.rows, width, height].join()
    // At a full scrollback the viewport stays put while markers move up.
    if (!dirty && frame === lastFrame) {
      let moved = false
      for (const item of screen.placements) {
        if (item.command.U || (item.marker && item.marker.line !== item.lastLine)) {
          moved = true
          break
        }
      }
      if (!moved) return
    }
    // addon-image may cache a second, resampled copy after a font change.
    reserve(screen)
    dirty = false
    lastFrame = frame
    const host = term.element?.querySelector(".xterm-screen")
    if (!host) return
    const visible: {
      image: KittyImage
      command: KittyCommand
      column: number
      row: number
      columns: number
      rows: number
      clip?: CellRun
    }[] = []
    const virtual = new Map<string, Placement>()
    for (const item of screen.placements) {
      if (!item.command.U) continue
      item.column = item.lastLine = Infinity
      virtual.set(item.image.id + ":" + item.command.p, item)
      virtual.set(item.image.id + ":0", item)
    }
    if (virtual.size) {
      const runs = imageCells(term)
      hideImageGlyphs(host, runs)
      for (const clip of runs) {
        const item = virtual.get(clip.image + ":" + clip.placement)
        if (!item || clip.column >= item.columns || clip.row >= item.rows) continue
        item.column = Math.min(item.column, clip.x)
        item.lastLine = Math.min(item.lastLine, top + clip.y)
        visible.push({ ...item, column: clip.x - clip.column, row: top + clip.y - clip.row, clip })
      }
    }
    for (const item of screen.placements) {
      if (item.command.U) continue
      if (item.marker) item.lastLine = item.marker.line
      const { row, column } = position(item)
      if (row < top + term.rows && row + item.rows > top && column < term.cols && column + item.columns > 0)
        visible.push({ ...item, row, column })
    }
    clearTimeout(wakeup)
    const now = performance.now()
    let next = Infinity
    for (const image of new Set(visible.map((item) => item.image))) {
      next = Math.min(next, image.bitmap.tick(now))
    }
    if (next !== Infinity) wakeup = setTimeout(invalidate, Math.max(16, Math.min(0x7fffffff, next - now)))
    visible.sort((a, b) => a.command.z - b.command.z || a.image.id - b.image.id)
    for (const behind of [false, true]) {
      const placements = visible.filter(({ command }) => (behind ? command.z < 0 : command.z >= 0))
      let layer = layers.get(behind)
      if (!placements.length) {
        layer?.remove()
        layers.delete(behind)
        continue
      }
      if (!layer) {
        layer = host.ownerDocument.createElement("canvas")
        layer.className = "xterm-kitty-layer"
        layer.style.pointerEvents = "none"
        if (behind) host.prepend(layer)
        else host.append(layer)
        layers.set(behind, layer)
      }
      const pixelWidth = Math.ceil(width * term.cols)
      const pixelHeight = Math.ceil(height * term.rows)
      if (layer.width !== pixelWidth) layer.width = pixelWidth
      if (layer.height !== pixelHeight) layer.height = pixelHeight
      const ctx = layer.getContext("2d")
      if (!ctx) continue
      ctx.clearRect(0, 0, pixelWidth, pixelHeight)
      for (const { image, command, row, column, columns, rows, clip } of placements) {
        const source = crop(image, command)
        const boxW = columns * width - command.X
        const boxH = rows * height - command.Y
        const scale = Math.min(boxW / source.width, boxH / source.height)
        if (scale <= 0) continue
        const w = source.width * scale
        const h = source.height * scale
        const x = column * width + command.X + (boxW - w) / 2
        const y = (row - top) * height + command.Y + (boxH - h) / 2
        const bitmap = image.bitmap.source(host.ownerDocument, core._themeService?.colors, paletteVersion)
        if (!bitmap) continue
        if (clip) {
          ctx.save()
          ctx.beginPath()
          ctx.rect(clip.x * width, clip.y * height, clip.length * width, height)
          ctx.clip()
        }
        ctx.drawImage(bitmap, command.x, command.y, source.width, source.height, x, y, w, h)
        if (clip) ctx.restore()
      }
    }
  }

  function removePlacement(screen: ScreenStorage, item: Placement) {
    if (!screen.placements.delete(item)) return
    item.marker?.dispose()
    for (const child of screen.placements) {
      if (child.parent === item) removePlacement(screen, child)
    }
    const { image } = item
    if (
      (!image.id || item.parent) &&
      screen.images.has(image) &&
      ![...screen.placements].some((other) => other.image === image)
    )
      image.remove()
    invalidate()
  }

  function place(screen: ScreenStorage, image: KittyImage, command: KittyCommand) {
    const { width, height } = cellSize()
    const source = crop(image, command)
    const { c, r, X, Y, C, p } = command
    if (X >= width || Y >= height || (command.U && (!image.id || command.P)) || (!command.P && command.Q))
      throw new ImageFailure("EINVAL")
    const aspect = source.width / source.height
    const columns = c || ((r ? (r * height - Y) * aspect : source.width) + X) / width
    const rows = r || ((c ? (c * width - X) / aspect : source.height) + Y) / height
    if (rows > 4096 || columns > 8192) throw new ImageFailure("ENOSPC")
    let old: Placement | undefined
    let parent: Placement | undefined
    for (const prev of screen.placements) {
      if (p && image.id && prev.image === image && prev.command.p === p) old = prev
      if (command.P && prev.image.id === command.P && prev.command.p === command.Q) parent = prev
    }
    if (command.P && !parent) throw new ImageFailure("ENOPARENT")
    let depth = 0
    for (let cursor = parent; cursor; cursor = cursor.parent) {
      if (cursor === old || (cursor.image !== image && cursor.image.id === image.id))
        throw new ImageFailure("ECYCLE")
      if (++depth > 8) throw new ImageFailure("ETOODEEP")
    }
    if (parent && old) {
      for (const item of screen.placements) {
        let distance = depth
        for (let cursor = item.parent; cursor; cursor = cursor.parent) {
          distance++
          if (cursor === old && distance > 8) throw new ImageFailure("ETOODEEP")
        }
      }
    }
    if (parent && !screen.images.has(image)) {
      // A child's upload cannot evict the parent it was just attached to.
      let used = image.size()
      for (const entry of screen.cache) used += entry.size()
      if (used > limit || screen.cache.size >= 1024) throw new ImageFailure("ENOSPC")
    }
    if (!old && screen.placements.size >= 1024) throw new ImageFailure("ENOSPC")
    const column = term.buffer.active.cursorX
    const lastRow = Math.ceil(rows) - 1
    const manual = !!(parent || command.U)
    if (!C && !manual) {
      for (let row = 0; row < lastRow; row++) core._inputHandler.lineFeed()
      core.buffer.x = Math.min(column + Math.ceil(columns), term.cols - 1)
    }
    // Anchor the end, so an image crossing the top of the scrollback is
    // not lost when its first row is trimmed. C=1 must not cause scrolling.
    const offset = C ? Math.min(lastRow, term.rows - term.buffer.active.cursorY - 1) : 0
    const marker = manual ? undefined : term.registerMarker(offset)
    const placement: Placement = {
      image,
      marker,
      parent,
      command,
      column,
      columns,
      rows,
      anchor: C ? offset : lastRow,
      lastLine: marker?.line ?? Infinity,
    }
    screen.placements.add(placement)
    marker?.onDispose(() => removePlacement(screen, placement))
    if (old) {
      // Replacing a parent moves its descendants rather than deleting them.
      for (const child of screen.placements) {
        if (child.parent === old) child.parent = placement
      }
      removePlacement(screen, old)
    }
    invalidate()
  }

  function removePlacements(
    screen: ScreenStorage,
    command: Pick<KittyCommand, "d" | "p" | "x" | "y" | "z">,
    specified?: KittyImage,
  ) {
    const { d, p, x, y, z } = command
    const kind = d.toLowerCase()
    if (!"ainrcpqxyz".includes(kind)) throw new ImageFailure("ENOTSUP")
    const cursor = term.buffer.active
    const affected = new Set<KittyImage>()
    if (specified && !p && (kind === "i" || kind === "n")) affected.add(specified)
    if (d === "R") {
      for (const image of screen.images) {
        if (image.id >= x && image.id <= y) affected.add(image)
      }
    }
    for (const placement of screen.placements) {
      if (placement.command.U && !"inr".includes(kind)) continue
      const { image, columns, rows } = placement
      const point = position(placement)
      const column = point.column
      const row = point.row - cursor.baseY
      const col = kind === "c" ? cursor.cursorX : x - 1
      const line = kind === "c" ? cursor.cursorY : y - 1
      const horizontal = col >= column && col < column + columns
      const vertical = line >= row && line < row + rows
      const match = {
        a: row < term.rows && row + rows > 0,
        i: image === specified && (!p || p === placement.command.p),
        n: image === specified && (!p || p === placement.command.p),
        r: image.id >= x && image.id <= y,
        c: horizontal && vertical,
        p: horizontal && vertical,
        q: horizontal && vertical && z === placement.command.z,
        x: horizontal,
        y: vertical,
        z: z === placement.command.z,
      }
      if (match[kind as keyof typeof match]) {
        affected.add(image)
        removePlacement(screen, placement)
      }
    }
    if (d !== kind) {
      for (const { image } of screen.placements) affected.delete(image)
      for (const image of affected) image.remove()
    }
  }

  function submit(command: KittyCommand, pixels?: KittyPixels) {
    const screen = active()
    let found: KittyImage | undefined
    for (const image of screen.images) {
      if (command.I ? image.number === command.I : command.i && image.id === command.i) found = image
    }
    if (command.a === "d" && command.d.toLowerCase() !== "f") return removePlacements(screen, command, found)
    if ("afcd".includes(command.a)) {
      if (!found) throw new ImageFailure("ENOENT")
      command.i = found.id
      const animation = found.bitmap
      if (command.a === "a") animation.control(command)
      else if (command.a === "d" && animation.count() === 1) {
        if (command.r > 1) throw new ImageFailure("ENOENT")
        found.remove()
      } else {
        if (command.a === "f" && !command.r) {
          let used = 0
          let frames = 0
          for (const entry of screen.cache) used += entry.size()
          for (const entry of screen.images) frames += entry.bitmap.count()
          if (
            animation.count() >= 128 ||
            frames >= 1024 ||
            used + animation.width * animation.height * 4 > limit
          )
            throw new ImageFailure("ENOSPC")
        }
        animation.edit(command, pixels, term.element?.ownerDocument)
      }
      invalidate()
      return
    }
    if (command.a === "p") {
      if (!found) throw new ImageFailure("ENOENT")
      command.i = found.id
      return place(screen, found, command)
    }
    if (!pixels) throw new ImageFailure("EINVAL")
    if (command.I) {
      while ([...screen.images].some((image) => image.id === nextId)) nextId++
      command.i = nextId++
    }
    if (!command.i && command.a === "t") return pixels.close()
    const bitmap = imageFrames(pixels)
    const image: KittyImage = {
      id: command.i,
      number: command.I,
      bitmap,
      size: bitmap.size,
      remove() {
        if (!screen.images.delete(image)) return
        screen.cache.delete(image)
        for (const item of screen.placements) {
          if (item.image === image) removePlacement(screen, item)
        }
        bitmap.close()
      },
    }
    // Reject an invalid replacement rectangle before discarding the old ID.
    if (command.a === "T") place(screen, image, command)
    if (!command.I) found?.remove()
    reserve(screen, bitmap.size())
    screen.images.add(image)
    screen.cache.add(image)
  }

  const addon = new ImageAddon({ enableSizeReports: false })
  term.loadAddon(addon)
  const storage = (addon as unknown as { _storage: AddonStorage })._storage
  let protocol: ReturnType<typeof kittyProtocol>
  try {
    if (!(storage?._images instanceof Map) || !storage._pixelLimit) throw new Error("Unsupported image addon")
    protocol = kittyProtocol(term, () => limit, submit)
  } catch (error) {
    addon.dispose()
    throw error
  }
  const add = storage.addImage.bind(storage)
  storage.addImage = (image) => {
    const screen = active()
    if (disposed || bytes(image) > limit) {
      if ("close" in image) image.close()
      return
    }
    reserve(screen, bytes(image))
    add(image)
    const record = storage._images.get(storage._lastId)
    if (!record) return
    const entry = {
      size: () => bytes(record.orig) + (record.orig !== record.actual ? bytes(record.actual) : 0),
      remove: () => record.marker.dispose(),
    }
    screen.cache.add(entry)
    record.marker.onDispose(() => screen.cache.delete(entry))
  }
  function setLimit(value: number) {
    limit = value
    // The addon applies its global pixel count after reserve(). It must
    // never evict an image belonging to the other screen.
    storage._pixelLimit = 2 * Math.floor(value / 4)
    reserve(screens.normal)
    reserve(screens.alternate)
  }
  setLimit(initialLimit)

  function clear(screen: ScreenStorage) {
    for (const image of screen.images) image.remove()
    invalidate()
  }
  function reset() {
    protocol.resetSession()
    clear(screens.normal)
    clear(screens.alternate)
    return false
  }
  const listeners = [
    term.onRender(render),
    term.buffer.onBufferChange(() => {
      protocol.resetSession()
      clear(screens.alternate)
    }),
    term.parser.registerCsiHandler({ final: "J" }, ([value]) => {
      if (value === 2) removePlacements(active(), { d: "a", p: 0, x: 0, y: 0, z: 0 })
      return false
    }),
    term.parser.registerEscHandler({ final: "c" }, reset),
    term.parser.registerCsiHandler({ intermediates: "!", final: "p" }, reset),
  ]
  const palette = core._themeService?.onChangeColors(() => {
    paletteVersion++
    invalidate()
  })
  if (palette) listeners.push(palette)
  return {
    setLimit,
    resetSession() {
      protocol.resetSession()
      clearTimeout(wakeup)
      // Keep visible history but prevent a new connection from looking up
      // or replacing an image by its identifier from a previous session.
      for (const screen of Object.values(screens)) {
        // A subsequent client must not be able to resurrect old images by
        // emitting placeholders with the previous client's image IDs.
        for (const item of screen.placements) {
          if (item.command.U) removePlacement(screen, item)
        }
        const pinned = new Set([...screen.placements].map(({ image }) => image))
        for (const image of screen.images) {
          image.bitmap.stop()
          if (pinned.has(image)) image.id = image.number = 0
          else image.remove()
        }
      }
    },
    dispose() {
      if (disposed) return
      disposed = true
      clearTimeout(wakeup)
      for (const listener of listeners) listener.dispose()
      reset()
      protocol.dispose()
      addon.dispose()
      for (const layer of layers.values()) layer.remove()
      layers.clear()
    },
  }
}
