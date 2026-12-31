import { HttpError } from '@capsem/sdk';
import { Transport } from '@capsem/sdk/transport';

export class ApiError extends Error {
  constructor(public status: number, public body: string) {
    super(`API error ${status}: ${body}`);
    this.name = 'ApiError';
  }
}

/**
 * How long the UI waits for one gateway call. The gateway gives ordinary
 * routes 120 s (fork, update and image create can take most of that) and
 * answers 504 itself when they overrun; the UI must not give up first.
 * Exec and run stretch their own deadline in the SDK.
 */
export const GATEWAY_REQUEST_BUDGET_MS = 125_000;

export function isAuthRefreshStatus(status: number): boolean {
  return status === 401 || status === 429;
}

interface Connection {
  url(): string;
  token(): string | null;
  refreshToken(): Promise<boolean>;
}

/** One transport, and how many calls are still using it. */
interface SharedTransport {
  readonly url: string;
  readonly token: string;
  readonly transport: Transport;
  calls: number;
}

/** The UI owns token refresh; the SDK owns authenticated HTTP and validation. */
export class GatewaySdk {
  #current: SharedTransport | null = null;

  constructor(private readonly connection: Connection) {}

  /**
   * Stop using the current transport. Closing a transport aborts its requests,
   * so one that still has calls is closed when the last of them ends.
   */
  release(): void {
    const released = this.#current;
    this.#current = null;
    if (released?.calls === 0) released.transport.close();
  }

  #acquire(url: string, token: string): SharedTransport {
    if (this.#current?.url !== url || this.#current.token !== token) {
      this.release();
      const transport = new Transport(url, token, { timeoutMs: GATEWAY_REQUEST_BUDGET_MS });
      this.#current = { url, token, transport, calls: 0 };
    }
    this.#current.calls += 1;
    return this.#current;
  }

  async call<T>(operation: (transport: Transport) => Promise<T>, retryAuth = true): Promise<T> {
    const token = this.connection.token();
    if (!token) throw new Error('Gateway not connected');
    const shared = this.#acquire(this.connection.url(), token);
    try {
      return await operation(shared.transport);
    } catch (error) {
      if (error instanceof DOMException && error.name === 'TimeoutError') {
        throw new ApiError(
          504,
          `Gateway did not answer within ${GATEWAY_REQUEST_BUDGET_MS / 1000} s; the operation may still be running`,
        );
      }
      if (!(error instanceof HttpError)) throw error;
      if (retryAuth && isAuthRefreshStatus(error.status) && await this.connection.refreshToken()) {
        return this.call(operation, false);
      }
      throw new ApiError(error.status, error.body);
    } finally {
      shared.calls -= 1;
      if (shared !== this.#current && shared.calls === 0) shared.transport.close();
    }
  }
}
