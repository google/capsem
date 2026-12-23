import type {Hypervisor} from '@capsem/sdk';
import {z} from 'zod';
import {defined, vmId, type RegisterTool} from './tools.js';

/** Largest file window one tool call returns; the transfer itself is whole-file. */
const MAX_READ_BYTES = 256 * 1024;
const GUEST_PATHS = 'Paths are the guest\'s: /root/x in a VM, /workspace/x in its container, '
  + 'or x relative to the workspace; other absolute paths are refused.';
const path = z.string().min(1).describe('File path as the guest sees it, or relative to the workspace');
const encoding = z.enum(['utf8', 'base64']).default('utf8').describe('How `content` is encoded');

export function registerFileTools(registerTool: RegisterTool, hypervisor: Hypervisor): void {
  registerTool('capsem_file_list', {
    description: `List files in a VM. ${GUEST_PATHS}`, effect: 'read',
    input: {
      vm_id: vmId,
      path: z.string().default('').describe('Directory to list; empty means the workspace root'),
      depth: z.number().int().positive().optional().describe('Directory levels to descend'),
    },
  }, ({vm_id, path, depth}, {signal}) => hypervisor.vm({id: vm_id}).files.list(path, {...defined({depth}), signal}));
  registerTool('capsem_file_read', {
    description: `Read part of a VM file as UTF-8 text or base64. ${GUEST_PATHS}`, effect: 'read',
    input: {
      vm_id: vmId, path, encoding,
      offset: z.number().int().nonnegative().default(0).describe('First byte to return'),
      max_bytes: z.number().int().positive().max(MAX_READ_BYTES).default(MAX_READ_BYTES).describe('Most bytes to return'),
    },
  }, async ({vm_id, path, encoding, offset, max_bytes}, {signal}) => {
    const data = await hypervisor.vm({id: vm_id}).files.read(path, {signal});
    const window = Buffer.from(data).subarray(offset, offset + max_bytes);
    return {
      path, encoding, size: data.byteLength, offset,
      content: window.toString(encoding),
      truncated: offset + window.byteLength < data.byteLength,
    };
  });
  registerTool('capsem_file_write', {
    description: `Write a VM file from UTF-8 text or base64, replacing any existing one. ${GUEST_PATHS} `
      + 'Returns the path the guest sees it at.',
    effect: 'destroy',
    input: {vm_id: vmId, path, encoding, content: z.string().describe('Complete new file content')},
  }, ({vm_id, path, content, encoding}, {signal}) =>
    hypervisor.vm({id: vm_id}).files.write(path, Uint8Array.from(Buffer.from(content, encoding)), {signal}));
}
