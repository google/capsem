import { EnvironmentDraftSchema } from '@capsem/sdk';

// These are the environment specification limits. The service also checks the
// boot policy and validates the complete draft before accepting a revision.
const maxNames = 128;
const maxNameBytes = 128;
const maxValueBytes = 16384;
const maxTotalBytes = 262144;

type Variable = { name: string; value: string };
type VariableChange = { previous?: Variable; next: Variable; bindings: string } | { previous: Variable };

export function environmentVariables(value: string): Record<string, string> | null {
  try {
    const variables = JSON.parse(value);
    const parsed = EnvironmentDraftSchema.safeParse({ name: 'variables', variables });
    if (parsed.success && Object.keys(parsed.data.variables ?? {}).length === Object.keys(variables).length) {
      return parsed.data.variables ?? {};
    }
  } catch {
    // Keep unparsed draft text available for correction.
  }
  return null;
}

function bindingNames(value: string): Set<string> {
  try {
    const secrets = JSON.parse(value);
    const parsed = EnvironmentDraftSchema.safeParse({ name: 'variables', secrets });
    if (parsed.success && Object.keys(parsed.data.secrets ?? {}).length === Object.keys(secrets).length) {
      return new Set(Object.values(parsed.data.secrets ?? {}).flatMap(binding => binding.env_name ? [binding.env_name] : []));
    }
  } catch {
    // Consult the same draft sections that will be reviewed together.
  }
  throw new Error('Check the secret bindings before staging a variable.');
}

export function stageEnvironmentVariable(value: string, change: VariableChange): string {
  const variables = environmentVariables(value);
  if (!variables) throw new Error('Check the environment variables JSON.');
  const previous = change.previous;
  if (previous && (!Object.hasOwn(variables, previous.name) || variables[previous.name] !== previous.value)) {
    throw new Error('This variable changed while editing. Reopen it to use the current draft.');
  }
  if (previous) delete variables[previous.name];
  if (!('next' in change)) return JSON.stringify(variables, null, 2);

  const next = change.next;
  if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(next.name) || next.name.length > maxNameBytes) {
    throw new Error('Enter a valid variable name using letters, digits and underscores, starting with a letter or underscore.');
  }
  if (Object.hasOwn(variables, next.name)) throw new Error('A variable with this name already exists.');
  if (next.value.includes('\0')) throw new Error('An environment variable cannot contain NUL characters.');
  const utf8 = new TextEncoder();
  if (utf8.encode(next.value).length > maxValueBytes) throw new Error(`Each variable value can use up to ${maxValueBytes} UTF-8 bytes.`);
  const usedByBindings = bindingNames(change.bindings);
  if (usedByBindings.has(next.name)) throw new Error('A secret binding already uses this variable name.');

  const staged = { ...variables, [next.name]: next.value };
  const names = new Set([...Object.keys(staged), ...usedByBindings]);
  if (names.size > maxNames) throw new Error(`An environment can inject up to ${maxNames} variable names including secret bindings.`);
  const bytes = Object.entries(staged).reduce((total, [name, value]) => total + utf8.encode(name).length + utf8.encode(value).length, 0);
  if (bytes > maxTotalBytes) throw new Error(`Ordinary variables can use up to ${maxTotalBytes} UTF-8 bytes in total.`);
  const result = JSON.stringify(staged, null, 2);
  if (!environmentVariables(result)) throw new Error('This variable name cannot be represented by the environment editor.');
  return result;
}
