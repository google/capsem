import type { VmSummary } from '../types/gateway';

/** A JSON log record: whether it is an error, and what it says to a human. */
function logRecord(line: string): { isError: boolean; text: string } | null {
  try {
    const { level, fields } = JSON.parse(line);
    return { isError: level === 'ERROR', text: [fields.message, fields.error ?? fields.reason].filter(Boolean).join(': ') };
  } catch {
    return null;
  }
}

/** The line of a failed start's log that names its cause: the choice
 * `boot_failure_summary` in capsem-core makes for the command line. */
function failureLine(log: string): string {
  const lines = log.split('\n').map(line => line.trim()).filter(Boolean).reverse();
  const fatal = lines.find(line => line.includes('FATAL:') && !logRecord(line));
  if (fatal) return fatal;
  let routine: string | undefined;
  for (const line of lines) {
    if (line.startsWith('Kernel Offset:') || line.startsWith('---[ end Kernel panic')) continue;
    const record = logRecord(line);
    if (!record) return line;
    if (record.isError) return record.text;
    routine ??= record.text;
  }
  return routine ?? '(log empty)';
}

/** Why a session stopped on its own or cannot start, if either is so. */
export function sessionProblem(vm: Pick<VmSummary, 'last_error' | 'resume_blocked_reason'>): string | null {
  const reason = vm.last_error ?? vm.resume_blocked_reason;
  if (reason == null) return null;
  // It may quote the guest's console: no control or text-direction characters.
  return failureLine(reason).replace(/[\p{Cc}\p{Cf}]/gu, '').slice(0, 300);
}
