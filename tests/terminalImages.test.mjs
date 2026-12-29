import assert from "node:assert/strict"
import { registerHooks } from "node:module"
import { test } from "node:test"
import { deflateSync } from "node:zlib"
import xterm from "@xterm/xterm"

// Node strips TypeScript but does not resolve Vite's extensionless imports.
const hooks = registerHooks({
  resolve(specifier, context, next) {
    return next(
      /^\.\/terminal(?:Kitty|ImageFrames|ImageCells)$/.test(specifier) ? specifier + ".ts" : specifier,
      context,
    )
  },
})
const { terminalImages } = await import("../src/terminalImages.ts")
const { imageFrames, colorize } = await import("../src/terminalImageFrames.ts")
const { imageCells } = await import("../src/terminalImageCells.ts")
hooks.deregister()

const packet = (data) => "\x1b_G" + data + "\x1b\\"
const write = (term, data) => new Promise((resolve) => term.write(data, resolve))

function fixture(t, limit = 320_000_000) {
  const term = new xterm.Terminal({ allowProposedApi: true, logLevel: "off", cols: 16, rows: 6 })
  const replies = []
  const decoded = []
  const previous = { ImageData: globalThis.ImageData, createImageBitmap: globalThis.createImageBitmap }
  globalThis.ImageData = class {
    constructor(data, width, height) {
      Object.assign(this, { data, width, height })
    }
  }
  globalThis.createImageBitmap = async (image) => {
    const bitmap = {
      ...image,
      closed: false,
      close() {
        this.closed = true
      },
    }
    decoded.push(bitmap)
    return bitmap
  }
  term.onData((data) => replies.push(data))
  const adapter = terminalImages(term, limit)
  t.after(() => {
    Object.assign(globalThis, previous)
    adapter.dispose()
    term.dispose()
  })
  return { term, adapter, decoded, replies, send: (...packets) => write(term, packets.map(packet).join("")) }
}

test("Kitty queries precede DA, never store the image and leave other parsers unchanged", async (t) => {
  const { term, adapter, replies, decoded } = fixture(t)
  const other = new xterm.Terminal({ allowProposedApi: true, logLevel: "off" })
  t.after(() => other.dispose())
  const probe = packet("i=31,s=1,v=1,a=q,t=d,f=24;AAAA")
  await write(term, "A" + probe + "\x1b[cB")
  assert.equal(replies[0], packet("i=31;OK"))
  assert.match(replies[1], /^\x1b\[\?62;/)
  assert.equal(decoded[0].closed, true)
  assert.equal(term.buffer.active.getLine(0).translateToString(true), "AB")
  await write(other, probe)
  await write(term, "\x1b_Pother\x1b\\" + probe.replace("_G", "P_G"))
  assert.equal(replies.length, 2)
  adapter.dispose()
  await write(term, probe)
  assert.equal(decoded.length, 1)
  assert.equal(term._core._inputHandler._parser._transitions, other._core._inputHandler._parser._transitions)
})

test("Kitty packets span writes, respect quiet mode and advance the cursor only on placement", async (t) => {
  const { term, decoded, replies, send } = fixture(t)
  const sequence = packet("i=5,s=2,v=1,f=24,m=1;/wAA") + packet("m=0;AP8=")
  await write(term, sequence.slice(0, 1))
  await write(term, sequence.slice(1, -7))
  assert.equal(decoded.length, 0)
  await write(term, sequence.slice(-7))
  assert.equal(replies.at(-1), packet("i=5;EINVAL"))
  await send("i=5,s=2,v=1,f=24,m=1;/wAA", "m=0;AP8A")
  assert.deepEqual([...decoded[0].data], [255, 0, 0, 255, 0, 255, 0, 255])
  assert.equal(term.buffer.active.cursorX, 0)
  await send("a=p,i=5,p=77,c=3,r=2,C=1")
  assert.equal(replies.at(-1), packet("i=5,p=77;OK"))
  assert.equal(term.buffer.active.cursorX, 0)
  assert.equal(term.buffer.active.cursorY, 0)
  await send("a=p,i=5,p=77,c=3,r=2,q=2")
  assert.equal(term.markers.length, 1)
  assert.equal(term.buffer.active.cursorX, 3)
  assert.equal(term.buffer.active.cursorY, 1)
  assert.equal(replies.length, 3)
  await send("a=d,d=i,i=5", "a=p,i=5,C=1")
  assert.equal(replies.at(-1), packet("i=5;OK"))
  await send("a=d,d=I,i=5", "a=p,i=5,q=1")
  assert.equal(replies.at(-1), packet("i=5;ENOENT"))
  assert.equal(decoded[0].closed, true)
  assert.equal(term.markers.length, 0)
})

test("Kitty accepts zlib pixels but blocks oversized data, malformed PNG and all indirect media", async (t) => {
  const { replies, decoded, send } = fixture(t, 8)
  const z = deflateSync(Buffer.from([0, 1, 2, 3])).toString("base64")
  const bomb = deflateSync(Buffer.alloc(100_000)).toString("base64")
  await send("a=T,i=1,o=z,s=1,v=1;" + z)
  assert.deepEqual([...decoded[0].data], [0, 1, 2, 3])
  await send("a=T,i=2,o=z,s=1,v=1;" + bomb, "a=T,i=3,f=100;dGVzdA==", "a=T,i=4,s=9,v=9;AAAA")
  assert.deepEqual(replies.slice(1), [packet("i=2;ENOSPC"), packet("i=3;EINVAL"), packet("i=4;ENOSPC")])
  const png = Buffer.from("89504e470d0a1a0a0000000d49484452ffffffffffffffff", "hex")
  await send("a=T,i=5,f=100;" + png.toString("base64"))
  assert.equal(replies.at(-1), packet("i=5;ENOSPC"))
  for (const medium of ["f", "t", "s"]) {
    await send("a=T,i=6,t=" + medium + ";ZXhhbXBsZQ==")
    assert.equal(replies.at(-1), packet("i=6;ENOTSUP"))
  }
  await send("a=T,i=7,t=f,q=2;ZXhhbXBsZQ==", "a=T,i=8\r,s=1,v=1;AAAA", "i=9;" + "A".repeat(6000))
  assert.equal(replies.length, 8)
  assert.equal(decoded.length, 1)
})

test("a sub-MB budget is independent on each screen and shrinks immediately", async (t) => {
  const { term, replies, decoded, send, adapter } = fixture(t, 4)
  await send("a=T,i=1,s=1,v=1;AAAA/w==")
  await write(term, "\x1b[?1049h")
  await send("a=T,i=2,s=1,v=1;/////w==", "a=p,i=1")
  assert.equal(replies.at(-1), packet("i=1;ENOENT"))
  assert.equal(decoded[0].closed, false)
  await write(term, "\x1b[?1049l")
  assert.equal(decoded[1].closed, true)
  await send("a=p,i=1")
  assert.equal(replies.at(-1), packet("i=1;OK"))
  adapter.setLimit(2_000_000_000)
  await send("a=T,i=3,s=1,v=1;AAAA/w==")
  adapter.setLimit(4)
  assert.equal(decoded[0].closed, true)
  assert.equal(decoded[2].closed, false)
  adapter.setLimit(3)
  assert.equal(decoded[2].closed, true)
})

test("an invalid replacement cannot evict a valid image or move the cursor", async (t) => {
  const { term, decoded, send, replies } = fixture(t, 4)
  await send("a=T,i=19,s=1,v=1;AAAA/w==", "a=T,i=19,s=1,v=1,c=4294967295;/////w==")
  assert.equal(replies.at(-1), packet("i=19;ENOSPC"))
  assert.equal(term.buffer.active.cursorX, 1)
  assert.equal(decoded[0].closed, false)
  assert.equal(decoded[1].closed, true)
  await send("a=p,i=19,x=3")
  assert.equal(replies.at(-1), packet("i=19;EINVAL"))
  await send("a=p,i=19,C=1")
  assert.equal(replies.at(-1), packet("i=19;OK"))
})

test("reconnection preserves displayed pixels and forgets identifiers and partial transfers", async (t) => {
  const { adapter, decoded, replies, send } = fixture(t)
  await send("a=T,i=3,s=1,v=1;AAAA/w==", "i=4,s=2,v=1,f=24,m=1;/wAA")
  adapter.resetSession()
  await send("m=0;AP8A", "a=p,i=3")
  assert.deepEqual(replies, [packet("i=3;OK"), packet("i=3;ENOENT")])
  assert.equal(decoded.length, 1)
  assert.equal(decoded[0].closed, false)
  adapter.dispose()
  assert.equal(decoded[0].closed, true)
})

test("clearing the visible screen retains scrollback, while a reset discards images", async (t) => {
  const { term, decoded, send, replies } = fixture(t)
  await send("a=T,I=19,s=1,v=1;AAAA/w==")
  assert.equal(replies.at(-1), packet("i=1,I=19;OK"))
  await write(term, "\r\n".repeat(term.rows + 1))
  await send("a=T,I=19,s=1,v=1;/////w==")
  assert.equal(replies.at(-1), packet("i=2,I=19;OK"))
  await write(term, "\x1b[2J")
  assert.equal(term.markers.length, 1)
  await send("a=p,I=19,C=1")
  assert.equal(replies.at(-1), packet("i=2,I=19;OK"))
  await send("a=d,d=N,I=19", "a=p,I=19")
  assert.equal(replies.at(-1), packet("i=1,I=19;OK"))
  assert.equal(decoded[0].closed, false)
  assert.equal(decoded[1].closed, true)
  await write(term, "\x1bc")
  assert.equal(decoded[0].closed, true)
  await send("a=p,I=19")
  assert.equal(replies.at(-1), packet("I=19;ENOENT"))
})

test("an in-flight decode cannot reply or allocate a placement after a session reset", async (t) => {
  const { term, replies, adapter, send } = fixture(t)
  const started = Promise.withResolvers()
  const pending = Promise.withResolvers()
  globalThis.createImageBitmap = () => {
    started.resolve()
    return pending.promise
  }
  let closed = false
  const done = send("a=T,i=9,f=24,s=1,v=1;AAAA")
  await started.promise
  adapter.resetSession()
  pending.resolve({
    width: 1,
    height: 1,
    close: () => {
      closed = true
    },
  })
  await done
  assert.equal(closed, true)
  assert.deepEqual(replies, [])
  assert.equal(term.markers.length, 0)
})

test("indexed color uses the active terminal palette, default colors and per-pixel alpha", async (t) => {
  const { send, replies, adapter } = fixture(t, 6)
  await send("a=T,i=31,f=16,s=1,v=1;AYA=", "a=p,i=31")
  assert.deepEqual(replies, [packet("i=31;OK"), packet("i=31;OK")])
  adapter.setLimit(5)
  await send("a=p,i=31", "a=q,i=32,f=8,s=1,v=1;+A==")
  assert.deepEqual(replies.slice(2), [packet("i=31;ENOENT"), packet("i=32;OK")])
  const colors = {
    ansi: Array(256).fill({ rgba: 0xaabbccff }),
    background: { rgba: 0x01020320 },
    foreground: { rgba: 0x998877ff },
    cursor: { rgba: 0xfedcbaff },
    cursorAccent: { rgba: 0x123456ff },
    selectionBackgroundOpaque: { rgba: 0x405060ff },
  }
  const rgba = new Uint8ClampedArray(16)
  colorize(new Uint8ClampedArray([0, 248, 249, 251]), rgba, colors)
  assert.deepEqual([...rgba], [170, 187, 204, 255, 1, 2, 3, 255, 153, 136, 119, 255, 1, 2, 3, 255])
  colorize(new Uint8ClampedArray([252, 15, 253, 0, 255, 255, 250, 128]), rgba, colors)
  assert.deepEqual([...rgba], [254, 220, 186, 15, 18, 52, 86, 0, 153, 136, 119, 255, 64, 80, 96, 128])
})

test("feature queries never interrupt a frame upload, or offer indirect access", async (t) => {
  const { replies, send, decoded } = fixture(t, 16)
  await send(
    "a=T,i=7,f=24,s=2,v=1;AAAA/wAA",
    "a=f,i=7,f=24,s=2,v=1,m=1;AP8A",
    "a=q,i=8,e=T,U=1,C=1,t=f",
    "a=q,i=9,e=f,r=1,X=1",
    "a=f,m=0;/wAA",
  )
  assert.deepEqual(replies, [
    packet("i=7;OK"),
    packet("i=8,e=T,C=1,U=1;OK"),
    packet("i=9,e=f,r=1,X=1;OK"),
    packet("i=7;OK"),
  ])
  assert.equal(decoded.length, 2)
  await send("a=f,i=7,f=24,s=2,v=1;AAAA/wAA")
  assert.equal(replies.at(-1), packet("i=7;ENOSPC"))
  assert.equal(decoded[2].closed, true)
  await send("a=d,d=F,i=7,r=2", "a=a,i=7,c=2")
  assert.equal(replies.at(-1), packet("i=7;ENOENT"))
  assert.equal(decoded[1].closed, true)
})

test("animation timing honors loading, finite looping and gapless frames", () => {
  const pixel = () => ({ width: 1, height: 1, close() {} })
  const root = pixel(),
    second = pixel(),
    third = pixel()
  const animation = imageFrames(root)
  const append = { a: "f", r: 0, c: 0, x: 0, y: 0, X: 0, Y: 0, C: 0, z: 20 }
  animation.edit(append, second)
  animation.control({ s: 2, r: 1, z: 10 })
  assert.equal(animation.tick(100), 110)
  assert.equal(animation.tick(110), 130)
  assert.equal(animation.source(), second)
  assert.equal(animation.tick(130), Infinity)
  animation.edit(append, third)
  assert.equal(animation.tick(145), 165)
  assert.equal(animation.source(), third)
  animation.control({ s: 3, v: 2, c: 1, r: 2, z: -1 })
  assert.equal(animation.tick(200), 210)
  assert.equal(animation.source(), root)
  assert.equal(animation.tick(210), 230)
  assert.equal(animation.source(), third)
  assert.equal(animation.tick(230), Infinity)
  assert.throws(() => animation.edit({ a: "c", r: 1, c: 1, w: 1, h: 1, x: 0, y: 0, X: 0, Y: 0 }), /EINVAL/)
  animation.close()
})

test("Kitty placeholders infer adjacent columns and carry the high image ID byte", async (t) => {
  const { term } = fixture(t)
  const marker = "\u{10eeee}"
  await write(
    term,
    "\x1b[38;5;42m" + marker + "\u0305\u0305\u030e" + marker + marker + "\r\n" + marker + "\u030d" + marker,
  )
  assert.deepEqual(imageCells(term), [
    { x: 0, y: 0, length: 3, row: 0, column: 0, image: 33554474, placement: 0 },
    { x: 0, y: 1, length: 2, row: 1, column: 0, image: 42, placement: 0 },
  ])
  await write(term, "\x1b[2J\x1b[H\x1b[4;58;5;6m" + marker + "\u030e\u030d")
  assert.deepEqual(imageCells(term), [{ x: 0, y: 0, length: 1, row: 2, column: 1, image: 42, placement: 6 }])
})

test("relative placements follow parent replacement, reject cycles and release descendants", async (t) => {
  const { send, term, replies, decoded } = fixture(t)
  await send(
    "a=T,i=11,p=1,U=1,c=2,r=2,s=1,v=1,f=24;AAAA",
    "a=T,i=12,p=2,P=11,Q=1,H=-1,V=2,s=1,v=1,f=24;AAAA",
    "a=T,i=13,p=3,P=12,Q=2,H=2,V=-1,s=1,v=1,f=24;AAAA",
  )
  assert.equal(term.buffer.active.cursorX, 0)
  assert.equal(term.markers.length, 0)
  await send("a=p,i=11,p=1,P=13,Q=3", "a=p,i=12,p=2,P=1,Q=1")
  assert.deepEqual(replies.slice(-2), [packet("i=11,p=1;ECYCLE"), packet("i=12,p=2;ENOPARENT")])
  await send("a=d,d=A", "a=p,i=11,p=1,C=1")
  assert.equal(replies.at(-1), packet("i=11,p=1;OK"))
  assert.equal(term.markers.length, 1)
  assert.ok(decoded.every((b) => !b.closed))
  await send("a=d,d=I,i=11")
  assert.ok(decoded.every((b) => b.closed))
  assert.equal(term.markers.length, 0)
})

test("a relative image cannot evict its own parent or survive a virtual session reset", async (t) => {
  const { send, adapter, decoded, replies } = fixture(t, 4)
  await send("a=T,i=1,p=1,U=1,s=1,v=1,f=24;AAAA", "a=T,i=2,P=1,Q=1,s=1,v=1,f=24;/wAA")
  assert.equal(replies.at(-1), packet("i=2;ENOSPC"))
  assert.equal(decoded[0].closed, false)
  assert.equal(decoded[1].closed, true)
  adapter.setLimit(8)
  await send("a=T,i=2,P=1,Q=1,s=1,v=1,f=24;/wAA")
  assert.equal(replies.at(-1), packet("i=2;OK"))
  adapter.resetSession()
  assert.ok(decoded.every((item) => item.closed))
})
