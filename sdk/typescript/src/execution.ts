import {ExecOutputEncoding, type ExecOutput, type ExecResponse} from './models/index.js';

/** Decode one stdout or stderr value to its exact bytes. */
export function decodeExecOutput(output: ExecOutput): Uint8Array {
  if (output.encoding === ExecOutputEncoding.UTF8) return new TextEncoder().encode(output.data);
  return Uint8Array.from(globalThis.atob(output.data), character => character.charCodeAt(0));
}

/** Command result with exact byte access and a useful string form. */
export class ExecResult implements ExecResponse {
  readonly stdout: ExecOutput;
  readonly stderr: ExecOutput;
  readonly exit_code: number;
  /** The output exceeded the capture limit, so stdout is a prefix. */
  readonly truncated?: boolean;

  /** @internal */
  constructor(response: ExecResponse) {
    this.stdout = response.stdout;
    this.stderr = response.stderr;
    this.exit_code = response.exit_code;
    if (response.truncated !== undefined) this.truncated = response.truncated;
  }
  get stdoutBytes(): Uint8Array {return decodeExecOutput(this.stdout);}
  get stderrBytes(): Uint8Array {return decodeExecOutput(this.stderr);}
  /**
   * What the command printed to stdout, without its final newline. Bytes that
   * are not UTF-8 appear as `\xNN`; use `stdoutBytes` for the exact output.
   */
  toString(): string {
    const text = this.stdout.encoding === ExecOutputEncoding.UTF8 ? this.stdout.data : escapeInvalidUtf8(this.stdoutBytes);
    return text.endsWith('\n') ? text.slice(0, -1) : text;
  }
}

function escapeInvalidUtf8(bytes: Uint8Array): string {
  const decoder = new TextDecoder('utf-8', {fatal: true, ignoreBOM: true});
  const parts: string[] = [];
  let start = 0;
  const flush = (end: number): void => {parts.push(decoder.decode(bytes.subarray(start, end)));};
  for (let at = 0; at < bytes.length;) {
    const lead = bytes[at] ?? 0;
    const length = lead < 0x80 ? 1 : lead < 0xE0 ? 2 : lead < 0xF0 ? 3 : 4;
    try {
      if (length > 1) decoder.decode(bytes.subarray(at, at + length));
      at += length;
    } catch {
      flush(at);
      parts.push(`\\x${lead.toString(16).padStart(2, '0')}`);
      start = ++at;
    }
  }
  flush(bytes.length);
  return parts.join('');
}

/** The service's ceiling for one exec or run, which is also its default. */
export const EXEC_TIMEOUT_CEILING_SECS = 60 * 60;
/** The gateway's budget for readiness, boot and teardown around a command. */
export const GATEWAY_REQUEST_BUDGET_SECS = 120;
/**
 * How long the service waits for a container workload to become ready, once
 * its image is downloaded, before it answers a create.
 */
export const CREATE_READY_SECS = 110;
/** How long the service allows for that download before a create or start. */
export const IMAGE_DOWNLOAD_SECS = 10 * 60;
/** Largest request body and workspace file the HTTP API accepts, in bytes. */
export const MAX_REQUEST_BODY_BYTES = 10 * 1024 * 1024;

/** Creation answers only after workload readiness, so allow its full window. */
export function createDeadlineMs(fallbackMs: number, startupSecs = 0, followImageUpdates = false): number {
  if (!Number.isInteger(startupSecs) || startupSecs < 0 || startupSecs > 2 ** 32 - 1) {
    throw new TypeError('Invalid approved startup timeout');
  }
  const imagePullSecs = followImageUpdates ? 15 * 60 : 0;
  const readySecs = CREATE_READY_SECS + IMAGE_DOWNLOAD_SECS + startupSecs;
  return Math.max(fallbackMs, (readySecs + GATEWAY_REQUEST_BUDGET_SECS + imagePullSecs) * 1000);
}

/** Stop, pause, delete and fork answer once the sandbox is saved, so wait as long as the gateway does. */
export function lifecycleDeadlineMs(fallbackMs: number): number {
  return Math.max(fallbackMs, GATEWAY_REQUEST_BUDGET_SECS * 1000);
}

/**
 * HTTP deadline for exec or run: the service answers only when the command
 * ends, so wait at least as long as the gateway does for it.
 */
export function commandDeadlineMs(fallbackMs: number, timeoutSecs: number | undefined): number {
  return Math.max(fallbackMs, ((timeoutSecs ?? EXEC_TIMEOUT_CEILING_SECS) + GATEWAY_REQUEST_BUDGET_SECS) * 1000);
}
