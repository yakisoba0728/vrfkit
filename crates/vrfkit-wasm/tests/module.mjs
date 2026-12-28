// Run on the final bytes after wasm-bindgen and Binaryen. No WASI prelude,
// shims, polyfills or filesystem functions are supplied to the instance.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { pathToFileURL } from 'node:url'

const dir = resolve(process.argv[2])
const read = name => readFileSync(join(dir, name))
const manifest = JSON.parse(read('build.json'))
const policy = JSON.parse(read('browser-policy.json'))
assert.equal(manifest.abi, 1)
assert.equal(manifest.memoryMaxPages, 4096)
assert.equal(policy.vrfkitVersion, manifest.version)
assert.equal(policy.schema, manifest.policyVersion)
assert.equal(policy.builds.length, 29)
assert.equal(policy.notes.length, 3)
assert.equal(policy.projection, 'native')
for (const [name, { bytes, sha256 }] of Object.entries(manifest.files)) {
  const content = read(name)
  assert.equal(content.length, bytes)
  assert.equal(createHash('sha256').update(content).digest('hex'), sha256)
  const data = content.toString('latin1')
  assert(!/\/(?:home|Users|private|tmp|var\/tmp)\/|[A-Za-z]:[\\/]Users[\\/]/.test(data))
  assert(!/VRFKIT_PRIVATE_CANARY|[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}/i.test(data))
}

const bytes = read('vrfkit_wasm_bg.wasm')
const mod = await WebAssembly.compile(bytes)
const imports = WebAssembly.Module.imports(mod)
const expected = [
  '__wbg___wbindgen_boolean_get', '__wbg___wbindgen_is_undefined', '__wbg___wbindgen_is_function',
  '__wbg___wbindgen_jsval_eq', '__wbg___wbindgen_memory', '__wbg___wbindgen_number_get',
  '__wbg___wbindgen_throw', '__wbg_buffer', '__wbg_buffer', '__wbg_byteLength',
  '__wbg_byteOffset', '__wbg_call', '__wbg_call', '__wbg_instanceof_ArrayBuffer',
  '__wbg_instanceof_Uint8Array', '__wbg_length', '__wbg_new_with_length',
  '__wbg_prototypesetcall', '__wbg_resizable', '__wbg_set', '__wbg_subarray',
  '__wbindgen_cast', '__wbindgen_init_externref_table'
]
assert.deepEqual(imports.map(({ module, kind, name }) => {
  assert.equal(module, './vrfkit_wasm_bg.js')
  assert.equal(kind, 'function')
  return name.replace(/_[a-f0-9]{16}$/, '')
}).sort(), expected.sort())
assert.deepEqual(WebAssembly.Module.exports(mod)
  .filter(e => e.kind === 'memory').map(e => e.name), ['memory'])
assert.equal(WebAssembly.Module.customSections(mod, 'name').length, 0)
assert.equal(WebAssembly.Module.customSections(mod, 'producers').length, 0)

let pos = 8
function unsigned() {
  let value = 0
  for (let i = 0; i < 5; i++) {
    assert(pos < bytes.length)
    const byte = bytes[pos++]
    value += (byte & 0x7f) * 2 ** (7 * i)
    if (byte < 128) return value
  }
  throw new Error('Invalid u32')
}

let minimum
while (pos < bytes.length) {
  const section = bytes[pos++]
  const length = unsigned()
  const end = pos + length
  assert(end <= bytes.length)
  if (section === 5) {
    assert.equal(minimum, undefined)
    assert.equal(unsigned(), 1)
    // The maximum is present. Shared, memory64 and custom page flags are absent.
    assert.equal(unsigned(), 1)
    minimum = unsigned()
    assert(minimum > 0 && minimum < 3840)
    assert.equal(unsigned(), 4096)
    assert.equal(pos, end)
  }
  pos = end
}
assert.equal(pos, bytes.length)

const js = read('vrfkit_wasm.js').toString('utf8')
assert(!/\beval\s*\(|\bnew Function\s*\(|\b(?:XMLHttpRequest|Worker|WebSocket|SharedArrayBuffer|Date|performance)\b/.test(js))
assert(!/\b(?:https?|wss?):\/\//.test(js))
const api = await import(pathToFileURL(join(dir, 'vrfkit_wasm.js')))
const core = await api.default({ module_or_path: mod })
assert.equal(api.abi_version(), 1)
assert(core.memory.buffer instanceof ArrayBuffer)
assert.equal(core.memory.buffer.byteLength, minimum * 65536)
assert.throws(() => core.memory.grow(4097 - minimum), RangeError)
assert.equal(core.memory.buffer.byteLength, minimum * 65536)
console.log('Verified ABI, imports, nonshared memory and package digests')
