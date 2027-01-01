'use strict';

const { MAX_STRING_LENGTH } = require('node:buffer').constants;
const { isSharedArrayBuffer, isUint8Array } = require('node:util/types');
const { setImmediate: yieldTurn } = require('node:timers/promises');
const native = require('./vrfkit-node.node');

if (native.abiVersion() !== 1 || native.version() !== require('./package.json').version) {
  throw new Error('Incompatible vrfkit-node.node. Rebuild the addon for this package.');
}

const MAX_INPUT = 256 * 1024 * 1024;
const COPY_CHUNK = 2 * 1024 * 1024;
const messages = {
  ERR_VRF_ARGUMENT: 'Invalid replay argument',
  ERR_VRF_EMPTY: 'Empty replay input',
  ERR_VRF_TOO_LARGE: 'Replay input exceeds 256 MiB',
  ERR_VRF_IO: 'Cannot read replay file',
  ERR_VRF_CONTAINER: 'Invalid or truncated replay container',
  ERR_VRF_UNSUPPORTED: 'Unsupported replay build',
  ERR_VRF_DECODE: 'Replay decoding or projection failed',
  ERR_VRF_LIMIT: 'Replay processing limit exceeded',
  ERR_VRF_INTERNAL: 'Internal replay processing error',
};

function failure(code, message = messages[code]) {
  return Object.assign(new Error(message), { code });
}

function publicError(error) {
  if (error instanceof Error && Object.hasOwn(messages, error.code)) return error;
  // Rust sends fixed codes as the reason. Never forward a decoder or OS message.
  const code = error?.message;
  return failure(Object.hasOwn(messages, code) ? code : 'ERR_VRF_INTERNAL');
}

function pathString(path) {
  if (typeof path !== 'string' || path.length === 0 || /[\0\uD800-\uDFFF]/u.test(path)) {
    throw failure('ERR_VRF_ARGUMENT', 'Expected a nonempty, well-formed file path');
  }
  return path;
}

function args(method, options = {}) {
  if (method === 'gameplay') return [];
  if (method === 'timeline') {
    if (typeof options !== 'string') {
      throw failure('ERR_VRF_ARGUMENT', 'Expected a string of timeline category names');
    }
    return [options, MAX_STRING_LENGTH];
  }
  if (options === null || typeof options !== 'object' || Array.isArray(options)) {
    throw failure('ERR_VRF_ARGUMENT', 'Expected an options object');
  }
  const flag = (key, fallback) => {
    const value = Object.hasOwn(options, key) ? options[key] : undefined;
    if (value === undefined) return fallback;
    if (typeof value === 'boolean') return value;
    throw failure('ERR_VRF_ARGUMENT', key + ' must be a boolean');
  };
  if (method !== 'view') return [flag('redact', true)];
  const hz = Object.hasOwn(options, 'sampleHz') ? options.sampleHz : undefined;
  if (hz !== undefined && (!Number.isInteger(hz) || hz < 0 || hz > 1000)) {
    throw failure('ERR_VRF_ARGUMENT', 'sampleHz must be an integer from 0 to 1000');
  }
  return [hz ?? 12, flag('gzip', false)];
}

// Read the actual view bounds, including for pooled Buffers and subclasses.
const typedArray = Object.getOwnPropertyDescriptors(Object.getPrototypeOf(Uint8Array.prototype));

function byteView(value) {
  if (!isUint8Array(value)) {
    throw failure('ERR_VRF_ARGUMENT', 'Expected a Buffer or Uint8Array');
  }
  const length = typedArray.byteLength.get.call(value);
  if (!length) throw failure('ERR_VRF_EMPTY');
  if (length > MAX_INPUT) throw failure('ERR_VRF_TOO_LARGE');
  return new Uint8Array(typedArray.buffer.get.call(value),
    typedArray.byteOffset.get.call(value), length);
}

function fromPath(path) {
  return new native.Request(pathString(path));
}

async function fromBytes(value) {
  const bytes = byteView(value);
  const length = bytes.byteLength;
  const shared = isSharedArrayBuffer(bytes.buffer);
  const request = new native.Request(length);
  // Bound copying per turn. Never hand a worker a pointer to JS-owned memory.
  for (let offset = 0; offset < length; offset += COPY_CHUNK) {
    if (offset) await yieldTurn();
    if (bytes.byteLength !== length) {
      throw failure('ERR_VRF_ARGUMENT', 'Replay input was detached or resized');
    }
    const chunk = bytes.subarray(offset, offset + COPY_CHUNK);
    request.append(shared ? new Uint8Array(chunk) : chunk);
  }
  return request;
}

async function run(prepare, source, method, options) {
  try {
    const params = args(method, options);
    const request = await prepare(source);
    return await request[method](...params);
  } catch (error) {
    throw publicError(error);
  }
}

exports.abiVersion = native.abiVersion;
exports.version = native.version;
exports.supportedBuilds = native.supportedBuilds;
exports.inspectPath = (path, options) => run(fromPath, path, 'inspect', options);
exports.inspectBytes = (buf, options) => run(fromBytes, buf, 'inspect', options);
exports.validatePath = (path, options) => run(fromPath, path, 'validate', options);
exports.validateBytes = (buf, options) => run(fromBytes, buf, 'validate', options);
exports.gameplayPath = path => run(fromPath, path, 'gameplay');
exports.gameplayBytes = buf => run(fromBytes, buf, 'gameplay');
exports.timelinePath = (path, categories = 'all') => run(fromPath, path, 'timeline', categories);
exports.timelineBytes = (buf, categories = 'all') => run(fromBytes, buf, 'timeline', categories);
exports.toVrfviewPath = (path, options) => run(fromPath, path, 'view', options);
exports.toVrfviewBytes = (buf, options) => run(fromBytes, buf, 'view', options);

exports.inspectPathSync = (path, options) => {
  try {
    return native.inspectPathSync(pathString(path), ...args('inspect', options));
  } catch (error) {
    throw publicError(error);
  }
};

exports.inspectBytesSync = (buf, options) => {
  try {
    const [redact] = args('inspect', options);
    const view = byteView(buf);
    return native.inspectBytesSync(isSharedArrayBuffer(view.buffer) ? new Uint8Array(view) : view, redact);
  } catch (error) {
    throw publicError(error);
  }
};
