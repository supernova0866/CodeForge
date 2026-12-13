// Copies Prettier into src/vendor so the formatter works offline.
import { cpSync, mkdirSync } from 'node:fs';
const from = 'node_modules/prettier/', to = 'src/vendor/prettier/';
mkdirSync(to + 'plugins', { recursive: true });
cpSync(from + 'standalone.js', to + 'standalone.js');
for (const p of ['babel', 'estree', 'postcss', 'html']) cpSync(`${from}plugins/${p}.js`, `${to}plugins/${p}.js`);
console.log('prettier vendored');
