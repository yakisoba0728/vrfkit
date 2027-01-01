import { copyFileSync, mkdirSync } from 'node:fs';
import '../index.js'; // Refuse to pack a missing or incompatible host binary.

const root = new URL('../', import.meta.url);
const licenses = new URL('licenses/', root);
mkdirSync(licenses, { recursive: true });
copyFileSync(new URL('../../LICENSE', root), new URL('Apache-2.0.txt', licenses));
copyFileSync(new URL('../../NOTICE.md', root), new URL('NOTICE.md', licenses));
