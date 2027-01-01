import { expect, it } from 'vitest';
import { sessionProblem } from '../session-problem';

const record = (level: string, fields: Record<string, string>) => JSON.stringify({ level, fields, target: 'p' });
const error = record('ERROR', { message: 'vsock failed', error: 'initial handshake failed' });
const routine = record('INFO', { message: 'terminal bridge: closed' });
const last = record('DEBUG', { message: 'security rule matched' });
const problem = (...lines: string[]) => sessionProblem({ last_error: lines.join('\n') });

// The cases of capsem-core's boot_failure_summary, which the command line uses.
it('names the cause of a failed start, not the last thing logged', () => {
  expect(problem(error, routine, last)).toBe('vsock failed: initial handshake failed');
  expect(problem(error, last, 'the VM owner was killed (signal: 9 (SIGKILL))')).toBe('the VM owner was killed (signal: 9 (SIGKILL))');
  expect(problem(routine, last)).toBe('security rule matched');
  const panic = ['Kernel panic - not syncing: Attempted to kill init!', 'Kernel Offset: 0x6600000 from 0xffffffff81000000',
    '---[ end Kernel panic - not syncing: Attempted to kill init! ]---', ''];
  expect(problem(...panic)).toBe('Kernel panic - not syncing: Attempted to kill init!');
  expect(problem('[capsem-init] FATAL: /dev/vdb not attached', ...panic)).toBe('[capsem-init] FATAL: /dev/vdb not attached');
  expect(problem('', ' \r')).toBe('(log empty)');
});

it('says why a session cannot be started again, and nothing for a healthy one', () => {
  expect(sessionProblem({ resume_blocked_reason: 'boot image is no longer installed' })).toBe('boot image is no longer installed');
  expect(sessionProblem({ last_error: 'crashed', resume_blocked_reason: 'blocked' })).toBe('crashed');
  expect(sessionProblem({ last_error: null })).toBeNull();
  expect(sessionProblem({})).toBeNull();
});

it('keeps what a guest printed to one short line of plain text', () => {
  expect(problem('\u001b[31mred\u0007 \u202ealert')).toBe('[31mred alert');
  expect(problem('x'.repeat(5000))).toHaveLength(300);
});
