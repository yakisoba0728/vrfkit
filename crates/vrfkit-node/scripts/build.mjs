import { spawnSync } from 'node:child_process';
import { copyFileSync } from 'node:fs';

// Ask Cargo which library it produced. This also handles an external
// CARGO_TARGET_DIR, a configured host target and platform-specific prefixes.
const root = new URL('../', import.meta.url);
const build = spawnSync('cargo', [
  '+1.86.0', 'build', '--manifest-path', 'Cargo.toml', '--locked', '--release',
  '--message-format=json-render-diagnostics',
], { cwd: root, encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'] });
if (build.error) throw build.error;
if (build.status !== 0) process.exit(build.status ?? 1);

const library = build.stdout.trim().split('\n')
  .map(line => JSON.parse(line))
  .find(event => event.reason === 'compiler-artifact' &&
    event.target.name === 'vrfkit_node' && event.target.crate_types.includes('cdylib'))
  ?.filenames.find(name => /\.(dll|so|dylib)$/.test(name));
if (!library) throw new Error('Cargo did not produce the vrfkit_node native library');
copyFileSync(library, new URL('vrfkit-node.node', root));
