import {expect, it} from 'vitest';
import {ExecResult} from '../src/index.js';
import {ExecResponseSchema} from '../src/validation/ExecResponse.js';

const result = (encoding: string, data: string) => new ExecResult(ExecResponseSchema.parse({
  stdout: {encoding, data}, stderr: {encoding: 'utf8', data: 'warning\n'}, exit_code: 3, truncated: true,
}));

it('prints the text of a command, without its final newline', () => {
  expect(result('utf8', 'café\n\n').toString()).toBe('café\n');
  expect(result('utf8', '\uFEFFx').toString()).toBe('\uFEFFx');
  expect(result('utf8', '').toString()).toBe('');
});

it('shows bytes that are not UTF-8 as escapes, never as base64', () => {
  // a FF E2 82 space b NUL newline
  const binary = result('base64', 'Yf/igiBiAAo=');
  expect(binary.toString()).toBe('a\\xff\\xe2\\x82 b\0');
  expect(binary.stdoutBytes).toEqual(Uint8Array.from([0x61, 0xFF, 0xE2, 0x82, 0x20, 0x62, 0, 0x0A]));
});

it('keeps the wire response, stderr, exit code and truncation', () => {
  const value = result('utf8', 'out');
  expect(new TextDecoder().decode(value.stderrBytes)).toBe('warning\n');
  expect(JSON.parse(JSON.stringify(value))).toEqual({
    stdout: {encoding: 'utf8', data: 'out'}, stderr: {encoding: 'utf8', data: 'warning\n'}, exit_code: 3, truncated: true,
  });
});
