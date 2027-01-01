import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, it } from 'vitest';

const SOURCE = join(import.meta.dirname, '../..');
const files = readdirSync(SOURCE, { recursive: true, encoding: 'utf8' });
const read = (extension: RegExp) =>
  files.filter(name => extension.test(name) && !name.includes('__tests__')).map(name => readFileSync(join(SOURCE, name), 'utf8')).join('\n');

it('gives a style to every theme colour a class names', () => {
  const styles = read(/\.css$/);
  const variables = new Set([...styles.matchAll(/^\s*--([a-z][a-z0-9-]*):/gm)].map(match => match[1]));
  const classes = read(/\.(svelte|ts|astro)$/).matchAll(/\b(?:bg|text|border|ring|fill|stroke|divide|outline)-([a-z][a-z0-9-]*)/g);
  const used = new Set([...classes].map(match => match[1]).filter(name => variables.has(name)));
  // Tailwind writes no rule, and no error, for a colour its theme lacks.
  expect(used.size).toBeGreaterThan(20);
  expect([...used].filter(name => !variables.has(`color-${name}`))).toEqual([]);
});
