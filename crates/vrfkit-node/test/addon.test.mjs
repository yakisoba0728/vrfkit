import assert from 'node:assert/strict';
import { createHook } from 'node:async_hooks';
import { execFileSync } from 'node:child_process';
import { once } from 'node:events';
import { mkdtempSync, rmSync, truncateSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test, { after } from 'node:test';
import { fileURLToPath } from 'node:url';
import { Worker } from 'node:worker_threads';
import { gunzipSync } from 'node:zlib';
import addon, * as named from '@vrfkit/node';

const root = fileURLToPath(new URL('../', import.meta.url));
const fixtures = JSON.parse(execFileSync('cargo', [
  '+1.86.0', 'run', '--quiet', '--locked', '--example', 'fixtures',
], { cwd: root, encoding: 'utf8' }));
const dir = mkdtempSync(join(tmpdir(), 'vrfkit-node-'));
after(() => rmSync(dir, { recursive: true, force: true }));

function file(name, data) {
  const path = join(dir, name + '.vrf');
  writeFileSync(path, data);
  return path;
}

const viewer = Buffer.from(fixtures.viewer);
const branches = [...fixtures.catalog, ...fixtures.regional].map(([branch]) => branch);
const viewerPath = file('synthetic-\uac00-\u{1f3ae}', viewer);
const methods = ['inspect', 'validate', 'gameplay', 'timeline', 'toVrfview'];

function isError(code) {
  return error => {
    assert.ok(error instanceof Error);
    assert.equal(error.code, code);
    assert.doesNotMatch(error.message, /synthetic|unmeasured|\.vrf/i);
    assert.ok(!error.message.includes(dir));
    return true;
  };
}

// Calling an async API must return a promise even on a preflight error.
async function rejected(promise, code) {
  assert.ok(promise instanceof Promise);
  await assert.rejects(promise, isError(code));
}

async function refuseBoth(bytes, path, code, operations = methods) {
  if (operations.includes('inspect')) {
    assert.throws(() => addon.inspectBytesSync(bytes), isError(code));
    assert.throws(() => addon.inspectPathSync(path), isError(code));
  }
  for (const method of operations) {
    await rejected(addon[method + 'Path'](path), code);
    await rejected(addon[method + 'Bytes'](bytes), code);
  }
}

test('CommonJS and ESM expose the same ABI and the full branch registry', () => {
  assert.equal(createRequire(import.meta.url)('@vrfkit/node'), addon);
  const api = [
    'abiVersion', 'version', 'supportedBuilds', 'inspectBytesSync', 'inspectPathSync',
    ...methods.flatMap(method => [method + 'Path', method + 'Bytes']),
  ];
  assert.deepEqual(Object.keys(addon).sort(), api.sort());
  for (const name of api) assert.equal(named[name], addon[name]);
  assert.equal(addon.abiVersion(), 1);
  assert.equal(addon.version(), createRequire(import.meta.url)('../package.json').version);
  const builds = addon.supportedBuilds();
  assert.equal(new Set(builds).size, 35);
  assert.deepEqual(builds, branches);
  builds.pop();
  assert.deepEqual(addon.supportedBuilds(), branches);
});

test('regional branches retain their exact names when sharing a catalog column', async () => {
  for (const [branch, data] of fixtures.regional) {
    const bytes = Buffer.from(data);
    const options = { redact: false };
    const metadata = JSON.parse(await addon.inspectBytes(bytes, options));
    assert.equal(metadata.header.replay_version.branch, branch);
    const check = await addon.validateBytes(bytes, options);
    assert.equal(check.verdict, 'no_content_blocks');
    assert.equal(JSON.parse(check.report).branch, branch);
  }
});

test('every measured build has path and byte parity on compressed movement data', async () => {
  await Promise.all(fixtures.catalog.map(async ([branch, data], index) => {
    const bytes = Buffer.from(data);
    const path = file('build-' + index, bytes);
    const options = { redact: false };
    const [metadata, check, game, timeline, view] = await Promise.all([
      addon.inspectBytes(bytes, options), addon.validateBytes(bytes),
      addon.gameplayBytes(bytes), addon.timelineBytes(bytes), addon.toVrfviewBytes(bytes),
    ]);
    assert.deepEqual(await Promise.all([
      addon.inspectPath(path, options), addon.validatePath(path),
      addon.gameplayPath(path), addon.timelinePath(path), addon.toVrfviewPath(path),
    ]), [metadata, check, game, timeline, view]);
    assert.equal(JSON.parse(metadata).header.replay_version.branch, branch);
    assert.equal(JSON.parse(metadata).replay_info.compressed, true);
    assert.equal(check.verdict, 'passed');
    assert.equal(JSON.parse(game).replay_build, branch);
    assert.equal(JSON.parse(view).provenance.build, branch);
  }));
});

test('all four inspection routes preserve views, redact by default and never expose opaque fields', async () => {
  const bytes = Buffer.from(fixtures.inventory);
  const path = file('inventory', bytes);
  const padded = new Uint8Array(bytes.length + 11).fill(0xff);
  padded.set(bytes, 7);
  const slice = padded.subarray(7, 7 + bytes.length);
  for (const redact of [true, false]) {
    const options = Object.freeze({ redact });
    const expected = addon.inspectPathSync(path, options);
    assert.equal(addon.inspectBytesSync(slice, options), expected);
    assert.equal(await addon.inspectPath(path, options), expected);
    assert.equal(await addon.inspectBytes(bytes, options), expected);
    assert.equal(await addon.inspectBytes(slice, options), expected);
    assert.doesNotMatch(expected, /synthetic-(key|opaque)/);
    const doc = JSON.parse(expected);
    assert.equal(doc.schema_version, 1);
    assert.equal(doc.file_size_bytes, bytes.length);
    assert.equal(doc.chunks.checkpoint, 1);
    assert.equal(doc.chunks.unknown, 1);
    assert.equal(doc.replay_info.friendly_name, redact ? null : 'synthetic "fixture"\nonly');
    assert.equal(doc.replay_info.timestamp_ticks, redact ? null : 123);
    assert.equal(doc.header.platform, redact ? null : 'synthetic-platform');
    assert.equal(doc.header.guid === null, redact);
    assert.equal(doc.header.replay_version.branch === null, redact);
    if (redact) {
      assert.equal(addon.inspectBytesSync(bytes), expected);
      assert.equal(await addon.inspectPath(path), expected);
      assert.doesNotMatch(expected, /synthetic/);
    }
  }
});

test('validation distinguishes block loss and absent evidence from unreadable inputs', async () => {
  for (const [name, verdict, exit] of [
    ['viewer', 'passed', 0], ['failed', 'failed', 1], ['preamble', 'no_content_blocks', 2],
  ]) {
    const bytes = new Uint8Array(fixtures[name]);
    const path = file('validation-' + name, bytes);
    for (const redact of [true, false]) {
      const result = await addon.validatePath(path, { redact });
      assert.deepEqual(await addon.validateBytes(bytes, { redact }), result);
      assert.deepEqual(Object.keys(result).sort(), ['passed', 'report', 'verdict']);
      assert.equal(result.passed, exit === 0);
      assert.equal(result.verdict, verdict);
      const report = JSON.parse(result.report);
      assert.equal(report.exit_code, exit);
      assert.equal(report.passed, result.passed);
      assert.equal(report.verdict, verdict);
      if (redact) {
        assert.equal(report.branch, null);
        assert.deepEqual(await addon.validateBytes(bytes), result);
      } else {
        assert.ok(branches.includes(report.branch));
      }
    }
  }
});

test('gameplay bytes match the facade and omit the synthetic subject', async () => {
  const text = await addon.gameplayPath(viewerPath);
  assert.equal(text, fixtures.gameplay);
  assert.equal(await addon.gameplayBytes(viewer), text);
  assert.ok(text.endsWith('}\n'));
  assert.doesNotMatch(text, /a{8}-a{4}/);
  const game = JSON.parse(text);
  assert.equal(game.schema_version, 1);
  assert.equal(game.coverage.block_verdict, 'passed');
  assert.equal(game.players.length, 1);
  assert.equal(game.counts.unplaced_starts, 1);
  assert.equal(game.rounds.length, 0);
});

test('timeline uses the facade presets, high mask bits and strict category selection', async () => {
  const padded = Buffer.concat([Buffer.alloc(3), viewer, Buffer.alloc(1)]);
  const view = new Uint8Array(padded.buffer, padded.byteOffset + 3, viewer.length);
  assert.equal(await addon.timelinePath(viewerPath), fixtures.timeline);
  assert.equal(await addon.timelineBytes(view), fixtures.timeline);
  for (const [categories, mask, version, count] of [
    ['all', 0x7fffff, 1, 23],
    ['everything', 0x3ffffffff, 2, 34],
    ['gameplay,damage', 3, 1, 2],
    [' RANDOM_STATE, gameplay ', 2 ** 33 + 1, 2, 2],
  ]) {
    const pending = addon.timelineBytes(view, categories);
    assert.ok(pending instanceof Promise);
    const text = await pending;
    assert.equal(await addon.timelinePath(viewerPath, categories), text);
    if (categories === 'everything') assert.equal(text, fixtures.everything);
    if (categories === 'all') assert.equal(text, fixtures.timeline);
    assert.ok(text.endsWith('}\n'));
    assert.doesNotMatch(text, /synthetic|a{8}-a{4}|\/Game\/|\/Script\//i);
    const report = JSON.parse(text);
    assert.equal(report.schema_version, version);
    assert.equal(report.enabled_mask, mask);
    assert.equal(Object.keys(report.counts).length, count);
    assert.ok(report.counts.gameplay > 0);
    assert.ok(report.events.some(event => event.category === 'gameplay'));
  }
  const refused = Buffer.from(fixtures.refused);
  await rejected(addon.timelineBytes(refused, 'regions'), 'ERR_VRF_DECODE');
  assert.equal(JSON.parse(await addon.timelineBytes(refused, 'gameplay')).counts.gameplay, 2);
});

test('timeline rejects invalid categories without echoing input', async () => {
  for (const invalid of [null, false, 34, ['gameplay'], {}, '', 'synthetic', '\ud800',
    'gameplay,', 'gameplay,GAMEPLAY', 'all,melee', 'everything,all']) {
    await rejected(addon.timelineBytes(viewer, invalid), 'ERR_VRF_ARGUMENT');
    await rejected(addon.timelinePath(viewerPath, invalid), 'ERR_VRF_ARGUMENT');
  }
});

test('viewer rate, gzip, final LF and bytes agree with the native facade', async () => {
  const bytes = new Uint8Array(viewer);
  for (const sampleHz of [0, 1, 12, 24, 1000]) {
    const options = { sampleHz, gzip: true };
    const plain = await addon.toVrfviewPath(viewerPath, { sampleHz });
    const gzip = await addon.toVrfviewBytes(bytes, options);
    assert.ok(Buffer.isBuffer(plain) && Buffer.isBuffer(gzip));
    assert.deepEqual(await addon.toVrfviewBytes(bytes, { sampleHz }), plain);
    assert.deepEqual(await addon.toVrfviewPath(viewerPath, options), gzip);
    assert.deepEqual(gunzipSync(gzip), plain);
    assert.equal(plain.at(-1), 10);
    const view = JSON.parse(plain);
    assert.equal(view.format, 'vrfview');
    assert.equal(view.provenance.redacted, true);
    assert.equal(view.provenance.sampleHz, sampleHz);
    assert.ok(view.tracks.length > 0);
    if (sampleHz === 12) assert.deepEqual(await addon.toVrfviewBytes(viewer), plain);
    if (sampleHz === 24) assert.deepEqual(gzip, Buffer.from(fixtures.gzip24));
  }
});

test('concurrent sampling rates select different poses and retain both endpoints', async () => {
  const bytes = Buffer.concat([viewer, Buffer.from(fixtures.motionChunk)]);
  const path = file('motion', bytes);
  const cases = [[0, 41], [1, 2], [12, 7], [24, 12], [1000, 41]];
  await Promise.all(cases.map(async ([sampleHz, count]) => {
    const [plain, member] = await Promise.all([
      addon.toVrfviewPath(path, { sampleHz }),
      addon.toVrfviewBytes(bytes, { sampleHz, gzip: true }),
    ]);
    assert.deepEqual(gunzipSync(member), plain);
    const { tracks, provenance } = JSON.parse(plain);
    assert.equal(provenance.counts.movement, count);
    assert.equal(tracks[0].samples.length, count * 6);
    assert.equal(tracks[0].samples[0], 1250);
    assert.equal(tracks[0].samples.at(-6), 1990);
  }));
});

test('empty, malformed and truncated containers reject cleanly on every route', async () => {
  const samples = [
    Buffer.alloc(0), Buffer.from([0]), Buffer.alloc(64), viewer.subarray(0, 40),
    viewer.subarray(0, -1), Buffer.concat([viewer, Buffer.alloc(7)]),
    Buffer.concat([viewer, Buffer.alloc(8, 0xff)]),
  ];
  for (const [index, data] of samples.entries()) {
    const code = data.length ? 'ERR_VRF_CONTAINER' : 'ERR_VRF_EMPTY';
    await refuseBoth(data, file('invalid-' + index, data), code);
  }
  assert.equal(await addon.gameplayBytes(viewer), fixtures.gameplay);
});

test('inspection checks structure even when a later decode must refuse the input', async () => {
  for (const [name, code] of [['unknown', 'ERR_VRF_UNSUPPORTED'], ['corrupt', 'ERR_VRF_CONTAINER']]) {
    const bytes = Buffer.from(fixtures[name]);
    const path = file(name, bytes);
    const report = await addon.inspectBytes(bytes);
    assert.equal(report, addon.inspectPathSync(path));
    assert.doesNotMatch(report, /unmeasured/);
    await refuseBoth(bytes, path, code, methods.slice(1));
  }
  await rejected(addon.toVrfviewBytes(Buffer.from(fixtures.preamble)), 'ERR_VRF_DECODE');
});

test('missing files and directories never disclose paths in errors', async () => {
  for (const path of [dir, join(dir, 'missing.vrf')]) {
    assert.throws(() => addon.inspectPathSync(path), isError('ERR_VRF_IO'));
    for (const method of methods) await rejected(addon[method + 'Path'](path), 'ERR_VRF_IO');
  }
});

test('input types and options are checked before native conversion', async () => {
  const code = 'ERR_VRF_ARGUMENT';
  for (const input of [null, undefined, {}, [], 'abc', new Int8Array(2), new Uint16Array(2),
    viewer.buffer, new DataView(viewer.buffer), new Uint8ClampedArray(2)]) {
    assert.throws(() => addon.inspectBytesSync(input), isError(code));
    for (const method of methods) await rejected(addon[method + 'Bytes'](input), code);
  }
  for (const input of ['', null, 3, viewer, 'a\0b', '\ud800']) {
    assert.throws(() => addon.inspectPathSync(input), isError(code));
    for (const method of methods) await rejected(addon[method + 'Path'](input), code);
  }
  for (const options of [null, false, [], { redact: 0 }, { redact: null }, { redact: 'false' }]) {
    assert.throws(() => addon.inspectPathSync(viewerPath, options), isError(code));
    await rejected(addon.inspectBytes(viewer, options), code);
    await rejected(addon.validatePath(viewerPath, options), code);
  }
  for (const sampleHz of [NaN, Infinity, -1, 0.1, 1001, 65536, 2 ** 32, null, '12', 12n]) {
    await rejected(addon.toVrfviewBytes(viewer, { sampleHz }), code);
    await rejected(addon.toVrfviewPath(viewerPath, { sampleHz }), code);
  }
  await rejected(addon.toVrfviewBytes(viewer, { gzip: 1 }), code);
});

test('concurrent paths and views schedule native work while the event loop runs', async () => {
  const expected = [
    addon.inspectBytesSync(viewer), await addon.validateBytes(viewer),
    fixtures.gameplay, Buffer.from(fixtures.gzip24),
  ];
  const options = { sampleHz: 24, gzip: true };
  const padded = Buffer.concat([Buffer.alloc(11), viewer, Buffer.alloc(7)]);
  const bytes = padded.subarray(11, -7);
  const calls = [
    () => addon.inspectPath(viewerPath), () => addon.validatePath(viewerPath),
    () => addon.gameplayPath(viewerPath), () => addon.toVrfviewPath(viewerPath, options),
    () => addon.inspectBytes(bytes), () => addon.validateBytes(bytes),
    () => addon.gameplayBytes(bytes), () => addon.toVrfviewBytes(bytes, options),
  ];
  // These inputs are below the cooperative copy threshold. A setImmediate
  // around synchronous decoding alone cannot satisfy this worker count.
  let jobs = 0;
  let ticks = 0;
  const hook = createHook({
    init(_id, type) {
      if (type === 'napi_rs_async_work') jobs++;
    },
  }).enable();
  const timer = setInterval(() => ticks++, 1);
  try {
    const pending = Array.from({ length: 16 * calls.length }, (_, i) => calls[i % calls.length]());
    assert.ok(pending.every(promise => promise instanceof Promise));
    const results = await Promise.all(pending);
    assert.equal(jobs, pending.length);
    assert.ok(ticks > 0, 'event loop made no progress during native jobs');
    results.forEach((value, i) => assert.deepEqual(value, expected[i % expected.length]));
  } finally {
    clearInterval(timer);
    hook.disable();
  }
  assert.deepEqual(bytes, viewer);
});

test('independent Node worker environments can use the addon at the same time', async () => {
  const workers = Array.from({ length: 3 }, async () => {
    const worker = new Worker([
      "const { parentPort, workerData } = require('node:worker_threads');",
      'const api = require(workerData.root);',
      'Promise.all([api.gameplayBytes(workerData.bytes), api.validatePath(workerData.path)])',
      '  .then(value => parentPort.postMessage(value));',
    ].join('\n'), { eval: true, workerData: { root, bytes: viewer, path: viewerPath } });
    const [[result], [code]] = await Promise.all([once(worker, 'message'), once(worker, 'exit')]);
    assert.equal(code, 0);
    assert.equal(result[0], fixtures.gameplay);
    assert.equal(result[1].passed, true);
  });
  await Promise.all(workers);
  assert.equal(await addon.gameplayBytes(viewer), fixtures.gameplay);
});

test('borrowed, shared and detached views never outlive a native borrow', async () => {
  const shared = new Uint8Array(new SharedArrayBuffer(viewer.length));
  shared.set(viewer);
  assert.equal(await addon.inspectBytes(shared), addon.inspectBytesSync(viewer));
  assert.equal(addon.inspectBytesSync(shared), addon.inspectBytesSync(viewer));
  const copy = new Uint8Array(viewer);
  const pending = addon.gameplayBytes(copy);
  copy.fill(0);
  assert.equal(await pending, fixtures.gameplay);

  const large = new Uint8Array(5 * 1024 * 1024);
  const interrupted = addon.inspectBytes(large);
  structuredClone(large.buffer, { transfer: [large.buffer] });
  await rejected(interrupted, 'ERR_VRF_ARGUMENT');
  await rejected(addon.inspectBytes(large), 'ERR_VRF_EMPTY');
  assert.throws(() => addon.inspectBytesSync(large), isError('ERR_VRF_EMPTY'));
});

test('256 MiB is inclusive across all routes and one more byte fails before decoding', async () => {
  const limit = 256 * 1024 * 1024;
  // Fill the replay with actual ReplayData, then use one unknown chunk
  // for the final partial extent. Assert the engine walked every frame.
  const chunk = Buffer.from(fixtures.dataChunk);
  const count = Math.floor((limit - viewer.length - 8) / chunk.length);
  const tail = viewer.length + count * chunk.length;
  const oversized = Buffer.alloc(limit + 1);
  oversized.set(viewer);
  oversized.fill(chunk, viewer.length, tail);
  oversized.writeUInt32LE(1234, tail);
  oversized.writeUInt32LE(limit - tail - 8, tail + 4);
  const bytes = oversized.subarray(0, limit);
  const path = file('boundary', bytes);
  const text = addon.inspectPathSync(path);
  assert.equal(JSON.parse(text).file_size_bytes, limit);
  assert.equal(JSON.parse(text).chunks.replay_data.count, count + 1);
  assert.equal(addon.inspectBytesSync(bytes), text);
  let turns = 0;
  const timer = setInterval(() => turns++, 1);
  try {
    assert.equal(await addon.inspectBytes(bytes), text);
  } finally {
    clearInterval(timer);
  }
  assert.ok(turns > 1, 'large byte staging did not yield to timers');
  assert.equal(await addon.inspectPath(path), text);
  const validation = await addon.validatePath(path);
  assert.ok(validation.passed);
  const report = JSON.parse(validation.report);
  assert.equal(report.unknown_chunks, 1);
  assert.equal(report.frames, count + 2);
  assert.deepEqual(await addon.validateBytes(bytes), validation);
  assert.equal(await addon.gameplayBytes(bytes), await addon.gameplayPath(path));
  assert.equal(await addon.timelineBytes(bytes, 'gameplay'), await addon.timelinePath(path, 'gameplay'));
  assert.deepEqual(await addon.toVrfviewBytes(bytes), await addon.toVrfviewPath(path));

  truncateSync(path, limit + 1);
  await refuseBoth(oversized, path, 'ERR_VRF_TOO_LARGE');
});
