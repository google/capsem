import type {EnvironmentRevisionReference, HistoryLayerFilter, HostLogSource, NetworkInfo, TimelineLayer} from './models/index.js';
import type {CallOptions} from './transport.js';

export type VmSelector = {id: string; name?: never} | {name: string; id?: never};
export interface Registry {username?: string; password?: string; ca_pem?: string}
export interface ImageListOptions extends CallOptions {refresh?: boolean}
export interface ImagePullOptions extends CallOptions {registry?: Registry; refresh?: boolean}
export interface CreateOptions extends CallOptions {
  environment?: EnvironmentRevisionReference;
  /** Follow the current saved environment's approved automatic image policy. */
  follow_image_updates?: boolean;
  /** ID or name of a persistent VM to clone before launching the destination. */
  from?: string;
  /** Stage the saved image for an attached container stream, without revising its content. */
  attach?: boolean;
  name?: string; cpus?: number; memory?: number;
  env?: Record<string, string>; labels?: Record<string, string>; networks?: readonly NetworkInfo[];
  image?: string; command?: readonly string[]; registry?: Registry;
}
/** Managed ownership is always unnamed and ephemeral. */
export type ManagedCreateOptions = Omit<CreateOptions, 'name' | 'follow_image_updates'> & {name?: never};
export interface RunOptions extends CallOptions {
  /** Exact saved revision for a plain VM. Excludes inline variables. */
  environment?: EnvironmentRevisionReference;
  timeout_secs?: number; cpus?: number; memory?: number; env?: Record<string, string>;
}
export interface DiagnosticOptions extends CallOptions {since?: string; limit?: number}
export interface TriageOptions extends DiagnosticOptions {vm_id?: string}
export interface LogOptions extends CallOptions {grep?: string; tail?: number; max_bytes?: number}
export interface HostLogOptions extends LogOptions {source?: HostLogSource}
export interface HistoryOptions extends CallOptions {
  limit?: number; offset?: number; search?: string; layer?: HistoryLayerFilter;
}
export interface TimelineOptions extends CallOptions {
  trace_id?: string; since?: string; limit?: number; layers?: TimelineLayer[];
}
export interface NetworkLogOptions extends CallOptions {
  cursor?: string; limit?: number; vm?: string; connection?: string; type?: string;
  decision?: string; since?: number; until?: number;
}
