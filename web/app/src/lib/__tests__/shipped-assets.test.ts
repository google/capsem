import { readdirSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

const publicDir = new URL('../../../public/', import.meta.url);

describe('Shipped assets', () => {
  // Astro copies public/ into dist/ as it is, and capsem-app embeds dist/.
  it('keeps databases and WebAssembly out of public/', () => {
    const files = readdirSync(publicDir, { recursive: true, encoding: 'utf8' });

    expect(files).toContain('favicon.svg');
    expect(files.filter((file) => /\.(db|db-shm|db-wal|sqlite|wasm)$/.test(file))).toEqual([]);
  });
});
