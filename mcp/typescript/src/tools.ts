import type {McpServer} from '@modelcontextprotocol/sdk/server/mcp.js';
import type {CallToolResult, ToolAnnotations} from '@modelcontextprotocol/sdk/types.js';
import {z} from 'zod';
import {failure, success} from './results.js';

/** What a call can do. Clients use these hints to decide when to ask their user. */
const EFFECTS = {
  read: {readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false},
  add: {readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: false},
  /** Repeating the same call leaves the same state. */
  set: {readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false},
  destroy: {readOnlyHint: false, destructiveHint: true, idempotentHint: true, openWorldHint: false},
  /** Runs caller-chosen code or a remote tool, which can do anything its VM allows. */
  execute: {readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true},
} satisfies Record<string, ToolAnnotations>;

interface Definition<S extends z.ZodRawShape> {
  description: string;
  effect: keyof typeof EFFECTS;
  input: S;
}

export type RegisterTool = <S extends z.ZodRawShape>(
  name: string, definition: Definition<S>,
  run: (input: z.infer<z.ZodObject<S>>, options: {signal: AbortSignal}) => Promise<object>,
) => void;

/** A tool's own MCP result, returned unchanged. */
export class ToolResult {
  constructor(readonly value: CallToolResult) {}
}

/** The only path to `server.registerTool`, so every tool refuses unknown arguments. */
export function registrar(server: McpServer): RegisterTool {
  return (name, {description, effect, input}, run) => {
    server.registerTool(name, {
      description, annotations: EFFECTS[effect], inputSchema: z.strictObject(input) as z.ZodType,
    }, async (args: unknown, extra: {signal: AbortSignal}): Promise<CallToolResult> => {
      try {
        const value = await run(args as never, {signal: extra.signal});
        return value instanceof ToolResult ? value.value : success(value);
      } catch (error) {
        return failure(error);
      }
    });
  };
}

export const vmId = z.uuid().describe('VM ID returned by capsem_vm_create or capsem_vm_list');
export const environmentId = z.uuid().describe('Environment ID; capsem_access_get lists the allowed ones');
export const timeoutSecs = z.number().int().positive().optional()
  .describe('Seconds the command may run; omitted means the service default of one hour');

/** Drop omitted arguments; the SDK distinguishes absent from undefined. */
export function defined<T extends object>(input: T): {[K in keyof T]?: Exclude<T[K], undefined>} {
  return Object.fromEntries(Object.entries(input).filter(([, value]) => value !== undefined)) as {
    [K in keyof T]?: Exclude<T[K], undefined>
  };
}
