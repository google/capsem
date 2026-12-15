import * as api from './operations/index.js';
import {
  CredentialStorage, type CredentialAccessResponse,
  type CredentialHttpBinding, type CredentialInjectResponse, type CredentialInventoryResponse, type CredentialLoginStarted,
  type CredentialLoginStatus,
} from './models/index.js';
import type {CallOptions, Transport} from './transport.js';

/** Explicit host material; responses contain only opaque references. */
export class Credentials {
  constructor(private readonly transport: Transport) {}

  async list(options: CallOptions = {}): Promise<CredentialInventoryResponse> {
    return api.listCredentials(this.transport, options);
  }

  async listForVm(id: string, options: CallOptions = {}): Promise<CredentialInventoryResponse> {
    return api.listVmCredentials(this.transport, {id}, options);
  }

  async beginLogin(id: string, binding: CredentialHttpBinding,
    options: CallOptions & {storage?: `${CredentialStorage}`; bindingId?: string} = {}): Promise<CredentialLoginStarted> {
    const storage = options.storage ?? CredentialStorage.FILE;
    if (!Object.values(CredentialStorage).includes(storage as CredentialStorage)) throw new TypeError('Invalid credential storage');
    const body = {binding, storage: storage as CredentialStorage, ...(options.bindingId ? {binding_id: options.bindingId} : {})};
    return api.beginCredentialLogin(this.transport, {id, body}, options);
  }

  async loginStatus(id: string, options: CallOptions = {}): Promise<CredentialLoginStatus> {
    return api.getCredentialLoginStatus(this.transport, {id}, options);
  }

  async inject(binding: CredentialHttpBinding, value: string,
    options: CallOptions & {storage?: `${CredentialStorage}`; bindingId?: string} = {}): Promise<CredentialInjectResponse> {
    if (typeof value !== 'string' || !value) throw new TypeError('Credential value must be a nonempty string');
    const storage = options.storage ?? CredentialStorage.FILE;
    if (!Object.values(CredentialStorage).includes(storage as CredentialStorage)) throw new TypeError('Invalid credential storage');
    return api.injectCredential(this.transport, {body: {
      binding, value, storage: storage as CredentialStorage,
      ...(options.bindingId ? {binding_id: options.bindingId} : {}),
    }}, options);
  }

  async requestAccess(id: string, binding: string | CredentialHttpBinding, options: CallOptions = {}): Promise<CredentialAccessResponse> {
    const body = typeof binding === 'string' ? {binding_id: binding} : {binding};
    return api.requestCredentialAccess(this.transport, {id, body}, options);
  }

}
