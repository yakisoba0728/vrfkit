// Run the synchronous API in a fresh worker. Only synthetic inputs belong here.
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { pathToFileURL } from 'node:url'
import { Worker, isMainThread, workerData } from 'node:worker_threads'
import { validate } from './validate.mjs'

if (isMainThread) {
  const worker = new Worker(new URL(import.meta.url), { workerData: process.argv.slice(2) })
  await new Promise((accept, reject) => {
    worker.once('error', reject)
    worker.once('exit', status => status ? reject(new Error('Worker failed')) : accept())
  })
} else {
  await exercise(...workerData)
}

async function exercise(dir, fixtures = process.env.VRFKIT_SYNTH_DIR) {
  const asset = name => readFileSync(resolve(dir, name))
  const load = name => Uint8Array.from(readFileSync(resolve(fixtures, name)))
  const policy = JSON.parse(asset('browser-policy.json'))
  const api = await import(pathToFileURL(resolve(dir, 'vrfkit_wasm.js')))
  const response = new Response(asset('vrfkit_wasm_bg.wasm'), { headers: { 'Content-Type': 'application/wasm' } })
  const { memory } = await api.default({ module_or_path: response })
  const convert = api.convert_vrf_to_vrfview_json
  const pages = () => memory.buffer.byteLength / 65536
  const noop = () => {}
  const throws = () => { throw new Error('VRFKIT_PRIVATE_CANARY') }
  const fail = (number, ...args) => assert.throws(() => convert(...args), e => e === number)
  const plain = load('plain.bin')
  const n = plain.length
  const range = (at, size) => plain.slice(at, at + size)
  const MiB = 1 << 20
  const window = MiB / 4
  assert.equal(api.abi_version(), 1)
  assert(n > 8 && n < window - 8)
  let calls = 0
  const count = () => { calls++ }
  for (const value of [false, null, 0, 1, {}, 'true', new Boolean(true), Symbol()]) {
    fail(13, n, count, count, value)
    fail(13, 0, count, count, value)
  }
  for (const value of [undefined, null, {}, -1, 0, 1.5, Infinity, NaN, '1', 1n, 256 * MiB + 1]) {
    fail(1, value, count, count)
  }
  assert.equal(calls, 0)

  for (const invalid of [
    null, {}, { call: range }, throws, () => undefined, () => Promise.resolve(plain),
    () => new DataView(plain.buffer), () => new Uint8ClampedArray(n), () => new Uint8Array(n - 1),
    () => new Uint8Array(n + 1), () => new Uint8Array(n + 1).subarray(1),
    () => new Uint8Array(n + 1).subarray(0, n), () => new Uint8Array(memory.buffer, 0, n),
    () => new Uint8Array(new SharedArrayBuffer(n)),
    () => new Uint8Array(new ArrayBuffer(n, { maxByteLength: n + 1 })),
    () => new Uint8Array(plain.buffer)
  ]) fail(2, n, invalid, noop)

  for (const invalid of [null, { call: noop }, throws, () => 1, () => null, () => false, async () => {}]) {
    fail(14, n, range, invalid)
  }
  for (const stop of [1, 2, 3]) {
    let stopped = false
    let late = 0
    fail(14, n, (...args) => {
      if (stopped) late++
      return range(...args)
    }, phase => {
      if (stopped) late++
      if (phase === stop) {
        stopped = true
        throws()
      }
    })
    assert(stopped && late === 0)
  }

  fail(3, 1, () => new Uint8Array(1), noop)
  fail(3, n - 1, range, noop)
  for (const [offset, status] of [[0, 3], [4, 4]]) {
    const damaged = plain.slice()
    damaged[offset] ^= 255
    fail(status, n, () => damaged.slice(), noop)
  }
  let pass = 0
  fail(2, n, () => ++pass === 1 ? plain.slice() : new Uint8Array(), noop)
  assert.equal(pass, 2)
  // Alter only the duration after the first traversal. Both copies still
  // have a valid preamble and equal byte lengths.
  const changed = plain.slice()
  const metadata = new DataView(changed.buffer)
  const duration = 12 + 20 * metadata.getUint32(8, true)
  changed[duration] ^= 1
  pass = 0
  fail(2, n, () => ++pass === 1 ? plain.slice() : changed.slice(), noop)
  assert.equal(pass, 2)
  const append = (kind, length) => (_, size) => {
    const bytes = new Uint8Array(size)
    bytes.set(plain)
    const view = new DataView(bytes.buffer)
    view.setUint32(n, kind, true)
    view.setUint32(n + 4, length, true)
    return bytes
  }
  fail(10, 64 * MiB, append(1, 32 * MiB + 1), noop)
  fail(10, 64 * MiB, append(3, MiB + 1), noop)

  // A failed refill in the middle of a pass cannot expose the old window.
  const multi = load('at-limit.bin')
  assert(multi.length > window)
  let reads = 0
  fail(2, multi.length, (at, len) => {
    reads++
    return at === 0 ? multi.slice(0, len) : new Uint8Array(len - 1)
  }, noop)
  assert.equal(reads, 2)

  function verify(size, read, label, redact, stepsPerPass = 5) {
    const steps = []
    const ranges = []
    const args = [size, (offset, length) => {
      ranges.push([offset, length])
      return read(offset, length)
    }, (...row) => { steps.push(row) }, redact]
    const output = convert(...args)
    assert(output instanceof Uint8Array && output.buffer instanceof ArrayBuffer)
    assert(output.buffer !== memory.buffer && !output.buffer.resizable)
    assert(output.byteOffset === 0 && output.byteLength === output.buffer.byteLength)
    assert(output.length > 0 && output.length <= 48 * MiB && output.at(-1) !== 10)
    const bytes = structuredClone(output, { transfer: [output.buffer] })
    assert.equal(output.byteLength, 0)
    const native = load(label + '.json')
    assert.equal(native.at(-1), 125, `${label}.json must end at the closing brace without a newline`)
    assert(Buffer.from(bytes).equals(native), `native CLI output differs for ${label}`)
    const text = new TextDecoder('utf-8', { fatal: true }).decode(bytes)
    assert(!text.includes('VRFKIT_PRIVATE_CANARY') && !text.includes('f'.repeat(12)))
    const doc = JSON.parse(text)
    validate(doc, policy)
    assert.equal(doc.provenance.counts.movement, 1)
    assert.equal(doc.provenance.diagnostics.duplicateTimes, label === 'at-limit' ? 8191 : 3)
    assert.deepEqual(doc.tracks[0].samples, [1250, 2, -2, 3, 90, 45])
    assert.equal(steps.length, 2 * stepsPerPass + 1)
    assert.deepEqual(steps.pop(), [3, 0, 0])
    for (const phase of [1, 2]) {
      const offsets = steps.splice(0, stepsPerPass)
      assert.deepEqual(offsets[0], [phase, 0, size])
      assert.deepEqual(offsets.at(-1), [phase, size, size])
      assert(offsets.every(([p, done, total], i) =>
        p === phase && total === size && Number.isSafeInteger(done) && (!i || done > offsets[i - 1][1])))
    }
    assert.equal(ranges.filter(([at]) => at === 0).length, 2)
    for (const [at, length] of ranges) {
      assert(Number.isSafeInteger(at) && at >= 0 && at < size)
      assert.equal(length, Math.min(window, size - at))
    }
    assert(ranges.reduce((sum, [, length]) => sum + length, 0) <= 2 * size)
    if (label !== 'at-limit') assert.deepEqual(ranges, Array(2).fill([0, Math.min(size, window)]))
    assert(pages() < 3840)
  }
  for (const label of ['plain', 'stored', 'at-limit']) {
    const bytes = load(label + '.bin')
    verify(bytes.length, (at, len) => bytes.slice(at, at + len), label, label === 'plain' ? undefined : true)
  }
  const tied = load('order-limit.bin')
  fail(11, tied.length, (at, len) => tied.slice(at, at + len), noop)
  for (const size of [48 * MiB - 1, 48 * MiB, 64 * MiB, 95 * MiB, 256 * MiB]) {
    verify(size, append(2, size - n - 8), 'plain', true, 6)
  }
  // A long stream of skipped checkpoints touches every range twice, with
  // the checkpoint header exactly at each window boundary after the first.
  // Construct only the current range and require byte-identical output.
  const padded = 95 * MiB
  let windowsRead = 0
  const longReplay = convert(padded, (at, length) => {
    assert.equal(at, (windowsRead++ * window) % padded)
    assert.equal(length, window)
    const bytes = new Uint8Array(length)
    if (at === 0) bytes.set(plain)
    const view = new DataView(bytes.buffer)
    const start = at === 0 ? n : 0
    view.setUint32(start, 2, true)
    view.setUint32(start + 4, length - start - 8, true)
    return bytes
  }, noop)
  assert.equal(windowsRead, 2 * padded / window)
  assert.deepEqual(longReplay, load('plain.json'))

  const inspect = api.inspect_vrf_json
  const check = text => {
    assert.equal(typeof text, 'string')
    assert(!text.includes('VRFKIT_PRIVATE_CANARY') && !text.includes('f'.repeat(12)))
    const doc = JSON.parse(text)
    assert.equal(doc.schema_version, 1)
    return doc
  }
  const header = check(inspect(n, range))
  assert.equal(header.file_size_bytes, n)
  assert.equal(header.supported, true)
  assert.equal(header.chunks.checkpoint, 2)
  assert.equal(header.chunks.replay_data.count, 2)
  assert.throws(() => inspect(n, count, false), e => e === 13)
  for (const method of [api.validate_vrf_json, api.gameplay_vrf_json]) {
    const steps = []
    const text = method(n, range, (...step) => { steps.push(step) }, true)
    const report = check(text)
    if (method === api.validate_vrf_json) {
      assert.equal(report.skipped_checkpoints, 2)
      assert.equal(report.exit_code, 0)
    } else {
      assert.equal(report.players.length, 1)
      assert(Array.isArray(report.rounds))
    }
    assert.deepEqual(steps.shift(), [1, 0, n])
    assert.deepEqual(steps.pop(), [3, 0, 0])
    assert.deepEqual(steps.at(-1), [1, n, n])
    assert(steps.every(([phase]) => phase === 1))
    assert.equal(method(n, range), text)
    assert.throws(() => method(n, count, count, false), e => e === 13)
    for (const invalid of [null, {}, throws, () => 1, async () => {}]) {
      assert.throws(() => method(n, count, invalid), e => e === 14)
    }
  }
  for (const method of [inspect, api.validate_vrf_json, api.gameplay_vrf_json]) {
    assert.throws(() => method(256 * MiB + 1, count), e => e === 1)
    assert.throws(() => method(n, throws), e => e === 2)
    assert.throws(() => method(1, range), e => e === 3)
    const size = 256 * MiB
    let windows = 0
    const read = append(2, size - n - 8)
    check(method(size, (at, length) => {
      windows++
      assert.equal(at, 0)
      assert.equal(length, window)
      return read(at, length)
    }))
    assert.equal(windows, 1)
  }
  assert.equal(calls, 0)
  const peak = pages()
  fail(2, n, () => {
    memory.grow(3839 - pages())
    return new Uint8Array()
  }, noop)
  assert.equal(pages(), 3839)
  fail(10, n, () => {
    memory.grow(1)
    return plain.slice()
  }, noop)
  assert.equal(pages(), 3840)
  fail(10, n, count, count)
  assert.equal(calls, 0)
  assert.throws(() => memory.grow(4097 - pages()), RangeError)
  memory.grow(4096 - pages())
  assert.equal(pages(), 4096)
  console.log('Worker native parity passed, peak %d pages before forced growth', peak)
}
