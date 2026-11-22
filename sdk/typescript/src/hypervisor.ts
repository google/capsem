import {Client} from './client.js';
import {localConnection} from '#local';
import {Debug} from './debug.js';
import {Images} from './images.js';
import {Environments} from './environments.js';
import {Mcps, Rules, Skills} from './catalogs.js';
import {Requests} from './requests.js';
import {Credentials} from './credentials.js';
import {Connections} from './connections.js';
import {ManagedSession} from './managed.js';
import {creationDeadlineMs} from './readiness.js';
import {registryAccess} from './registry.js';
import {commandDeadlineMs} from './execution.js';
import * as api from './operations/index.js';
import * as models from './models/index.js';
import type {CreateOptions, ManagedCreateOptions, HostLogOptions, RunOptions, VmSelector} from './options.js';
import {Transport, type CallOptions, type TransportOptions} from './transport.js';
import {Mcp, Networks} from './resources.js';
import {VM} from './vm.js';

function memoryMb(memory: number | undefined): number | null {
  if (memory === undefined) return null;
  if (!Number.isSafeInteger(memory) || memory <= 0) throw new TypeError('Memory must be a positive GiB count');
  const megabytes = memory * 1024;
  if (!Number.isSafeInteger(megabytes)) throw new TypeError('Memory is too large');
  return megabytes;
}

export class Hypervisor extends Client {
  readonly networks: Networks;
  /** The MCP servers every VM runs, from settings and corp config. */
  readonly mcp: Mcp;
  readonly debug: Debug;
  readonly images: Images;
  readonly environments: Environments;
  readonly skills: Skills;
  readonly rules: Rules;
  readonly mcps: Mcps;
  readonly requests: Requests;
  readonly credentials: Credentials;
  readonly connections: Connections;
  constructor(url?: string, token?: string, options: TransportOptions = {}) {
    if (url === undefined && token === undefined) [url, token] = localConnection();
    else if (url === undefined || token === undefined) {
      throw new TypeError('Provide both gateway URL and token, or neither for local Capsem');
    }
    const transport = new Transport(url, token, options);
    super(transport);
    this.networks = new Networks(transport);
    this.mcp = new Mcp(transport);
    this.debug = new Debug(transport);
    this.images = new Images(transport);
    this.environments = new Environments(transport);
    this.skills = new Skills(transport);
    this.rules = new Rules(transport);
    this.mcps = new Mcps(transport);
    this.requests = new Requests(transport);
    this.credentials = new Credentials(transport);
    this.connections = new Connections(transport);
  }
  async info(options: CallOptions = {}): Promise<models.HypervisorInfo> {
    return api.getHypervisorInfo(this.transport, options);
  }
  async list(options: CallOptions = {}): Promise<models.ListResponse> {
    return api.listVms(this.transport, options);
  }
  vm(selector: VmSelector): VM {
    return new VM(this.transport, selector);
  }
  async create(options: CreateOptions = {}): Promise<VM> {
    const body = provisionRequest(options);
    const timeoutMs = await creationDeadlineMs(this.transport, body, options);
    const response = await api.createVm(this.transport, {body}, {...options, timeoutMs});
    return VM.bind(this.transport, response.id, response.name, body.attach === true || body.container != null ? true : body.environment != null || body.from != null ? undefined : false);
  }
  async managed(options: ManagedCreateOptions = {}): Promise<ManagedSession> {
    if (options.name !== undefined) throw new TypeError('Managed sessions must be unnamed');
    return ManagedSession.open(this.transport, provisionRequest(options), options);
  }
  async withManaged<T>(options: ManagedCreateOptions, work: (vm: VM, signal: AbortSignal) => Promise<T>): Promise<T> {
    return (await this.managed(options)).run(work);
  }
  async log(options: HostLogOptions = {}): Promise<models.HostLogsResponse> {
    return api.getHypervisorLogs(this.transport, {...options, name: options.source ?? models.HostLogSource.SERVICE}, options);
  }
  async run(command: string, options: RunOptions = {}): Promise<models.ExecResponse> {
    if (options.environment !== undefined && options.env !== undefined) {
      throw new TypeError('a saved environment cannot be combined with inline variables');
    }
    const ram_mb = memoryMb(options.memory);
    return api.runVm(this.transport, {body: {
      command, timeout_secs: options.timeout_secs ?? null,
      cpus: options.cpus ?? null, ram_mb, env: options.env ?? null,
      ...(options.environment === undefined ? {} : {environment: options.environment}),
    }}, {...options, timeoutMs: options.timeoutMs ?? commandDeadlineMs(this.transport.timeoutMs, options.timeout_secs)});
  }
  async purge(options: CallOptions & {all?: boolean} = {}): Promise<models.PurgeResponse> {
    return api.purgeVms(this.transport, {body: {all: options.all ?? false}}, options);
  }
  async update(options: CallOptions = {}): Promise<models.UpdateActionResponse> {
    return api.updateHypervisor(this.transport, {body: {confirmed: true}}, options);
  }
  async restart(options: CallOptions = {}): Promise<models.RestartResponse> {
    return api.restartHypervisor(this.transport, options);
  }
}

function provisionRequest(options: CreateOptions): models.ProvisionRequest {
  if (options.follow_image_updates !== undefined && typeof options.follow_image_updates !== 'boolean') {
    throw new TypeError('follow_image_updates must be a boolean');
  }
  if (options.follow_image_updates && (options.environment === undefined || options.from !== undefined)) {
    throw new TypeError('Following image updates requires a fresh creation from a saved environment');
  }
  if (options.attach !== undefined && typeof options.attach !== 'boolean') throw new TypeError('attach must be a boolean');
  if (options.attach && options.environment === undefined) throw new TypeError('Attached execution requires a saved environment');
  if (options.environment !== undefined && (options.env !== undefined || options.image !== undefined)) {
    throw new TypeError('A saved environment cannot include inline variables or image overrides');
  }
  if (options.cpus !== undefined && (!Number.isSafeInteger(options.cpus) || options.cpus < 1)) {
    throw new TypeError('cpus must be positive');
  }
  if (options.image === undefined && (options.command !== undefined || options.registry !== undefined)) {
    throw new TypeError('Container command and registry require an image');
  }
  if (options.image !== undefined && (typeof options.image !== 'string' || !options.image)) {
    throw new TypeError('Image must be a nonempty string');
  }
  const ram_mb = memoryMb(options.memory);
  const registry = registryAccess(options.registry);
  const container = options.image === undefined ? undefined : {
    image: options.image,
    args: [...(options.command ?? [])],
    env: options.env ?? {},
    ...(registry === undefined ? {} : {registry}),
    attach: false,
  };
  return {
    ...(options.environment === undefined ? {} : {environment: options.environment}),
    ...(options.follow_image_updates === true ? {follow_image_updates: true} : {}),
    ...(options.from === undefined ? {} : {from: options.from}),
    ...(options.attach === true ? {attach: true} : {}),
    name: options.name || null, persistent: Boolean(options.name),
    cpus: options.cpus ?? null, ram_mb,
    env: container === undefined ? options.env ?? null : null,
    ...(options.labels === undefined ? {} : {labels: options.labels}),
    networks: (options.networks ?? []).map(network => network.name),
    ...(container === undefined ? {} : {container}),
  };
}
