// node tests/abi.mjs <package-directory> <private-synthetic-directory>
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { pathToFileURL } from 'node:url'
import { validate } from './validate.mjs'

const dir = resolve(process.argv[2])
const fixtures = resolve(process.argv[3] ?? process.env.VRFKIT_SYNTH_DIR)
const policy = JSON.parse(readFileSync(join(dir, 'browser-policy.json')))
const api = await import(pathToFileURL(join(dir, 'vrfkit_wasm.js')))
const bytes = readFileSync(join(dir, 'vrfkit_wasm_bg.wasm'))
const response = new Response(bytes, { headers: { 'Content-Type': 'application/wasm' } })
const { memory } = await api.default({ module_or_path: response })
const convert = api.convert_vrf_to_vrfview_json
const noop = () => {}
const marker = 'VRFKIT_PRIVATE_CANARY'
const unexpected = () => { throw new Error(marker) }
const refuse = (code, ...args) => assert.throws(
  () => convert(...args), e => typeof e === 'number' && e === code
)
const read = name => Uint8Array.from(readFileSync(join(fixtures, name)))
const plain = read('plain.bin')
const n = plain.length
const range = (offset, length) => plain.slice(offset, offset + length)
assert.equal(api.abi_version(), 1)

// Validate both uncompressed and stored-block paths, independent JS output,
// two logical traversals, synchronous progress, and exact native bytes.
for (const label of ['plain', 'stored']) {
  const input = read(label + '.bin')
  const golden = read(label + '.json')
  const steps = []
  const ranges = []
  const result = convert(input.length, (at, len) => {
    ranges.push([at, len])
    return input.slice(at, at + len)
  }, (...args) => { steps.push(args) }, label === 'plain' ? undefined : true)
  assert.deepEqual(ranges, [[0, input.length], [0, input.length]])
  assert.equal(steps.length, 11)
  for (const phase of [1, 2]) {
    const values = steps.filter(s => s[0] === phase)
    assert.deepEqual(values[0], [phase, 0, input.length])
    assert.deepEqual(values.at(-1), [phase, input.length, input.length])
    for (let j = 1; j < values.length; j++) assert(values[j - 1][1] < values[j][1])
  }
  assert.deepEqual(steps.at(-1), [3, 0, 0])
  assert(result instanceof Uint8Array)
  assert(result.buffer instanceof ArrayBuffer && result.buffer !== memory.buffer)
  assert.equal(result.byteOffset, 0)
  assert.equal(result.byteLength, result.buffer.byteLength)
  const copy = structuredClone(result, { transfer: [result.buffer] })
  assert.equal(result.byteLength, 0)
  assert.deepEqual(copy, golden)
  const text = new TextDecoder('utf-8', { fatal: true }).decode(copy)
  assert(!text.includes(marker) && !text.includes('f'.repeat(12)))
  const doc = JSON.parse(text)
  validate(doc, policy)
  for (const change of [
    d => { d.players[0].label = marker },
    d => { d.provenance.redacted = false },
    d => { d.provenance.build = marker },
    d => { d.map.url = marker },
    d => { d.provenance.counts[marker] = 0 },
    d => { d.events.push({ t: 0, kind: 'kill', weapon: marker }) },
    d => { d.tracks[0].samples[2] = marker }
  ]) {
    const altered = structuredClone(doc)
    change(altered)
    assert.throws(() => validate(altered, policy))
  }
}

let callbacks = 0
const called = () => { callbacks++ }
for (const invalid of [0, -1, 1.5, Infinity, NaN, '1', null, undefined, 1n, {}, 67108865]) {
  refuse(1, invalid, called, called)
}
for (const other of [false, null, 0, 1, 'true', marker, {}, new Boolean(true)]) {
  refuse(13, n, called, called, other)
}
assert.equal(callbacks, 0)
refuse(3, 1, () => new Uint8Array(1), noop)
for (const bad of [
  null, {}, { call: () => plain }, unexpected, () => undefined, () => Promise.resolve(plain),
  () => new DataView(plain.buffer), () => new Uint8Array(n - 1), () => new Uint8Array(n + 1),
  () => new Uint8Array(n + 1).subarray(1), () => new Uint8Array(n + 1).subarray(0, n),
  () => new Uint8Array(memory.buffer, 0, n),
  () => new Uint8Array(new SharedArrayBuffer(n)),
  () => new Uint8Array(new ArrayBuffer(n, { maxByteLength: n + 1 }))
]) refuse(2, n, bad, noop)
for (const bad of [null, { call: noop }, unexpected, () => Promise.resolve(), () => true, () => 0]) {
  refuse(14, n, range, bad)
}
for (const phase of [1, 2, 3]) {
  refuse(14, n, range, p => { if (p === phase) unexpected() })
}
for (const code of [3, 4]) {
  const data = plain.slice()
  data[code === 3 ? 0 : 4] ^= 0xff
  refuse(code, n, () => data.slice(), noop)
}
refuse(3, n - 1, () => plain.slice(0, -1), noop)
let pass = 0
refuse(2, n, () => ++pass === 1 ? plain.slice() : new Uint8Array(0), noop)
assert.equal(pass, 2)

// This fixture has 8,194 mapped corrections at the same timestamp. Carry
// all groups across block boundaries. Publishing a prefix would lose ties.
const tied = read('order-limit.bin')
refuse(11, tied.length, (at, len) => tied.slice(at, at + len), noop)

// Padding is a single skipped checkpoint. A 64 MiB input should still only
// fetch one 256 KiB window per traversal. No full-sized allocation is needed.
const MiB = 1024 * 1024
for (const size of [48 * MiB - 1, 48 * MiB, 64 * MiB]) {
  const ranges = []
  const padded = (at, length) => {
    ranges.push([at, length])
    const chunk = new Uint8Array(length)
    chunk.set(plain)
    const view = new DataView(chunk.buffer)
    view.setUint32(n, 2, true)
    view.setUint32(n + 4, size - n - 8, true)
    return chunk
  }
  assert.deepEqual(convert(size, padded, noop), read('plain.json'))
  assert.deepEqual(ranges, [[0, 262144], [0, 262144]])
}
refuse(10, 64 * MiB, (_at, length) => {
  const out = new Uint8Array(length)
  out.set(plain)
  const header = new DataView(out.buffer)
  header.setUint32(n, 1, true)
  header.setUint32(n + 4, 32 * MiB + 1, true)
  return out
}, noop)
assert.deepEqual(convert(n, range, noop), read('plain.json'))

const pages = () => memory.buffer.byteLength / 65536
refuse(2, n, () => {
  memory.grow(3839 - pages())
  return new Uint8Array(0)
}, noop)
assert.equal(pages(), 3839)
memory.grow(1)
refuse(10, n, called, called)
assert.equal(callbacks, 0)
memory.grow(4096 - pages())
assert.throws(() => memory.grow(1), RangeError)
console.log('Verified native parity, admission, ranges, privacy, progress, transfer and memory')
