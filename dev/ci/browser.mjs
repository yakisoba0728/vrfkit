// Check the final optimized bytes and run the web binding in a fresh worker.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { appendFileSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { pathToFileURL } from 'node:url'
import { isMainThread, Worker, workerData } from 'node:worker_threads'

if (isMainThread) {
  const worker = new Worker(new URL(import.meta.url), { workerData: process.argv.slice(2) })
  const result = await new Promise((resolve, reject) => {
    worker.once('error', reject)
    worker.once('exit', resolve)
  })
  assert.equal(result, 0)
} else {
  const [dir, replay] = workerData
  const bytes = readFileSync(join(dir, 'vrfkit_wasm_bg.wasm'))
  const glue = readFileSync(join(dir, 'vrfkit_wasm.js'), 'utf8')
  for (const path of [process.env.HOME, process.env.GITHUB_WORKSPACE, process.env.RUNNER_TEMP]) {
    if (path && path.length > 1) assert(!bytes.includes(path) && !glue.includes(path), 'absolute build path in output')
  }
  assert(!/\beval\s*\(|\bnew Function\s*\(|\b(?:XMLHttpRequest|WebSocket|SharedArrayBuffer|Date|performance)\b/.test(glue))
  assert(!/\b(?:https?|wss?):\/\//.test(glue))
  const module = await WebAssembly.compile(bytes)
  const allow = new Set([
    '__wbg___wbindgen_boolean_get', '__wbg___wbindgen_is_undefined', '__wbg___wbindgen_is_function',
    '__wbg___wbindgen_jsval_eq', '__wbg___wbindgen_memory', '__wbg___wbindgen_number_get',
    '__wbg___wbindgen_throw', '__wbg_buffer', '__wbg_byteLength', '__wbg_byteOffset', '__wbg_call',
    '__wbg_instanceof_ArrayBuffer', '__wbg_instanceof_Uint8Array', '__wbg_length', '__wbg_new_with_length',
    '__wbg_new_typed', '__wbg_has', '__wbg_add',
    '__wbg_prototypesetcall', '__wbg_resizable', '__wbg_set', '__wbg_subarray',
    '__wbindgen_cast', '__wbindgen_init_externref_table',
  ])
  for (const entry of WebAssembly.Module.imports(module)) {
    assert.equal(entry.kind, 'function')
    assert.equal(entry.module, './vrfkit_wasm_bg.js')
    assert(allow.has(entry.name.replace(/_[a-f0-9]{16}$/, '')), 'unexpected browser import')
  }
  assert.deepEqual(WebAssembly.Module.exports(module).filter(e => e.kind === 'memory').map(e => e.name), ['memory'])
  for (const section of ['name', 'producers']) assert.equal(WebAssembly.Module.customSections(module, section).length, 0)
  const api = await import(pathToFileURL(join(dir, 'vrfkit_wasm.js')))
  const { memory } = await api.default({ module_or_path: module })
  const pages = () => memory.buffer.byteLength / 65536
  assert.equal(api.abi_version(), 1)
  assert(memory.buffer instanceof ArrayBuffer)
  assert(pages() > 0 && pages() < 3840)
  const input = Uint8Array.from(readFileSync(replay))
  const convert = api.convert_vrf_to_vrfview_json
  let callbacks = 0
  const refuse = () => { callbacks++ }
  assert.throws(() => convert(input.length, refuse, refuse, false), e => e === 13)
  for (const length of [0, 256 * 1024 * 1024 + 1]) {
    assert.throws(() => convert(length, refuse, refuse), e => e === 1)
  }
  assert.equal(callbacks, 0)
  const readAt = (offset, length) => input.slice(offset, offset + length)
  const header = JSON.parse(api.inspect_vrf_json(input.length, readAt))
  assert.equal(header.supported, true)
  assert.equal(header.replay_info.friendly_name, null)
  assert.equal(JSON.parse(api.validate_vrf_json(input.length, readAt)).verdict, 'passed')
  assert.equal(JSON.parse(api.gameplay_vrf_json(input.length, readAt)).coverage.block_verdict, 'passed')
  for (const bad of [() => new Uint8Array(0), (_, n) => new Uint8Array(memory.buffer, 0, n),
    (_, n) => new Uint8Array(n + 1).subarray(1), (_, n) => new Uint8Array(new SharedArrayBuffer(n))]) {
    assert.throws(() => convert(input.length, bad, () => {}), e => e === 2)
  }
  assert.throws(() => convert(input.length, readAt, () => true), e => e === 14)
  const progress = []
  const reads = []
  const data = convert(input.length, (offset, length) => {
    assert(Number.isSafeInteger(offset) && Number.isSafeInteger(length))
    assert.equal(length, Math.min(256 * 1024, input.length - offset))
    assert(length > 0 && offset >= 0 && offset + length <= input.length)
    assert(pages() <= 3840)
    reads.push([offset, length])
    return readAt(offset, length)
  }, (...args) => { progress.push(args) }, true)
  // A seek can skip an entire window of checkpoint bytes on either pass.
  assert.equal(reads.filter(([offset]) => offset === 0).length, 2)
  assert(reads.reduce((n, [, length]) => n + length, 0) <= 2 * input.length)
  assert.deepEqual(progress.at(-1), [3, 0, 0])
  for (const phase of [1, 2]) {
    const sequence = progress.filter(row => row[0] === phase)
    assert.deepEqual(sequence[0], [phase, 0, input.length])
    assert.deepEqual(sequence.at(-1), [phase, input.length, input.length])
    assert(sequence.every((row, i) => i === 0 || sequence[i - 1][1] < row[1]))
  }
  assert(data instanceof Uint8Array && data.buffer instanceof ArrayBuffer && data.buffer !== memory.buffer)
  assert.equal(data.byteOffset, 0)
  assert.equal(data.byteLength, data.buffer.byteLength)
  assert(data.byteLength > 0 && data.byteLength <= 48 * 1024 * 1024)
  assert(pages() <= 3840)
  const bundle = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(data))
  assert.equal(bundle.format, 'vrfview')
  assert.equal(bundle.version, 1)
  assert.equal(bundle.provenance.redacted, true)
  assert.equal(bundle.provenance.source, 'vrfkit')
  assert.equal(bundle.provenance.projection, 'native')
  assert.equal(bundle.provenance.sampleHz, 12)
  assert(bundle.events.length <= 131072)
  assert(bundle.players.length && bundle.tracks.length)
  assert.notEqual(data.at(-1), 10)
  const digest = createHash('sha256').update(data).update('\n').digest('hex')
  // A missing maximum and a smaller maximum must both fail. Grow only after
  // the final conversion, so the smoke check cannot change its allocation.
  assert.throws(() => memory.grow(4097 - pages()), RangeError)
  memory.grow(4096 - pages())
  assert.equal(pages(), 4096)
  if (process.env.GITHUB_OUTPUT) appendFileSync(process.env.GITHUB_OUTPUT, 'viewer_sha256=' + digest + '\n')
  console.log('Browser ABI, memory, imports, redaction and conversion passed')
}
