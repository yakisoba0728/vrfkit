// Inspect the optimized on-disk artifact, including its declared memory.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { readFileSync, readdirSync } from 'node:fs'
import { resolve } from 'node:path'
import { pathToFileURL } from 'node:url'
import { checkPolicy } from './validate.mjs'

const root = resolve(process.argv[2])
const read = file => readFileSync(resolve(root, file))
const json = file => JSON.parse(read(file))
const pkg = json('package.json')
const build = json('build.json')
const policy = json('browser-policy.json')
assert(pkg.name === '@vrfkit/browser' && pkg.private === true && pkg.type === 'module' && !pkg.scripts)
assert(pkg.version === build.version && pkg.version === policy.vrfkitVersion)
assert(build.abi === 1 && build.memoryMaxPages === 4096 && policy.abi === 1)
assert(build.policyVersion === 1 && policy.schema === 1 && policy.projection === 'native')
assert(policy.builds.length === 35 && policy.notes.length === 3 && policy.maps.length === 14)
assert.equal(policy.builds.filter(branch => branch.includes('release-china-')).length, 7)
assert(policy.agents.length === 30 && policy.weapons.length === 38 && policy.armor.length === 3)
assert(policy.limits.inputBytes === 256 * 1024 * 1024 && policy.limits.windowBytes === 256 * 1024)
assert(policy.limits.outputBytes === 48 * 1024 * 1024 && policy.limits.events === 131072)
assert(policy.limits.memoryMaxPages === 4096 && policy.limits.memorySoftPages === 3840)
assert(build.wasmBindgen === '0.2.126' && build.wasmBindgenCli === build.wasmBindgen && build.binaryen === '123')
checkPolicy(policy)
const files = [
  'vrfkit_wasm.js', 'vrfkit_wasm.d.ts', 'vrfkit_wasm_bg.wasm', 'vrfkit_wasm_bg.wasm.d.ts',
  'browser-policy.json', 'package.json', 'THIRD-PARTY-NOTICES.md', 'NOTICE.md', 'LICENSE',
  'vendor/oozextract/LICENSE'
]
assert.deepEqual(Object.keys(build.files).sort(), files.sort())
assert.deepEqual(readdirSync(root, { recursive: true }).map(s => s.replaceAll('\\', '/')).sort(),
  [...files, 'vendor', 'vendor/oozextract', 'build.json'].sort())
for (const file of files) {
  const contents = read(file)
  assert.equal(build.files[file].bytes, contents.length)
  assert.equal(build.files[file].sha256, createHash('sha256').update(contents).digest('hex'))
  let raw = contents.toString('latin1')
  // The facade links ContainerError::MissingLocalReplayVersion. Pin the
  // entire public format diagnostic, never allow arbitrary GUIDs in it.
  if (file === 'vrfkit_wasm_bg.wasm') {
    raw = raw.replace(/missing LocalFileReplay custom version \(GUID [A-F0-9-]{36}\)/, message => {
      assert.equal(createHash('sha256').update(message).digest('hex'),
        '6524b2b246e829fbee4d79a9a454c5cf4ba9c9de6cb520451186a2855d1c7470')
      return ''
    })
  }
  assert(!/\/(?:Users|home|private|tmp|var\/tmp)\/|[A-Z]:[\\/]Users[\\/]/i.test(raw))
  assert(!/VRFKIT_PRIVATE_CANARY|[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}/i.test(raw))
}

const wasm = read('vrfkit_wasm_bg.wasm')
const compiled = await WebAssembly.compile(wasm)
const names = WebAssembly.Module.imports(compiled).map(entry => {
  assert.equal(entry.module, './vrfkit_wasm_bg.js')
  assert.equal(entry.kind, 'function')
  return entry.name.replace(/_[a-f0-9]{16}$/, '')
})
const required = [
  ...'is_function is_undefined boolean_get number_get jsval_eq memory throw'.split(' ')
    .map(s => '__wbg___wbindgen_' + s),
  ...'buffer buffer byteLength byteOffset call call instanceof_ArrayBuffer instanceof_Uint8Array length prototypesetcall resizable'
    .split(' ').map(s => '__wbg_' + s),
  '__wbg_new_typed', '__wbg_has', '__wbg_add', '__wbg_new_with_length', '__wbg_set', '__wbg_subarray',
  '__wbindgen_init_externref_table', '__wbindgen_cast'
]
assert.deepEqual(names.sort(), required.sort())
for (const name of ['name', 'producers']) assert.equal(WebAssembly.Module.customSections(compiled, name).length, 0)
const memories = WebAssembly.Module.exports(compiled).filter(x => x.kind === 'memory')
assert.deepEqual(memories.map(x => x.name), ['memory'])

let at = 8
function u32() {
  let n = 0
  for (let shift = 0; shift <= 28; shift += 7) {
    assert(at < wasm.length)
    const octet = wasm[at++]
    n += (octet & 127) * 2 ** shift
    if (octet < 128) return n
  }
  assert.fail('Invalid section length')
}
let minimum
while (at < wasm.length) {
  const id = wasm[at++]
  const end = u32() + at
  assert(end <= wasm.length)
  if (id === 5) {
    assert.equal(minimum, undefined)
    assert.equal(u32(), 1)
    assert.equal(u32(), 1) // maximum present, no shared/memory64/custom page flags
    minimum = u32()
    assert(minimum > 0 && minimum < 3840)
    assert.equal(u32(), 4096)
    assert.equal(at, end)
  }
  at = end
}
assert(minimum)
const glue = read('vrfkit_wasm.js').toString('utf8')
assert(!/\b(?:eval\s*\(|new Function\s*\(|(?:XMLHttpRequest|Worker|WebSocket|SharedArrayBuffer|Date|performance)\b)|\b(?:https?|wss?):\/\//.test(glue))
const api = await import(pathToFileURL(resolve(root, 'vrfkit_wasm.js')))
const { memory } = await api.default({ module_or_path: compiled })
assert.equal(api.abi_version(), 1)
assert(memory.buffer instanceof ArrayBuffer)
assert.equal(memory.buffer.byteLength, minimum * 65536)
assert.throws(() => memory.grow(4097 - minimum), RangeError)
assert.equal(memory.grow(4096 - minimum), minimum)
assert.equal(memory.buffer.byteLength, 4096 * 65536)
console.log('Verified package, policy, %d imports and memory (%d to 4096 pages)', names.length, minimum)
