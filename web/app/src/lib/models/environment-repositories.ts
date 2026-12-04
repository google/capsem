import { EnvironmentDraftSchema } from '@capsem/sdk';
import { sameEnvironmentValue, type EnvironmentDraft, type EnvironmentSpecification } from './environment-editor';

export type RepositorySelection = NonNullable<EnvironmentDraft['repositories']>[number];
export type SavedRepository = NonNullable<EnvironmentSpecification['repositories']>[number];

export function repositoryDraft(value: string): RepositorySelection[] | null {
  try {
    const result = EnvironmentDraftSchema.safeParse({ name: 'repository', repositories: JSON.parse(value) });
    return result.success ? result.data.repositories ?? [] : null;
  } catch {
    return null;
  }
}

export function savedRepositoryCommit(selection: RepositorySelection, saved: SavedRepository[]) {
  return saved.find(pin => pin.url === selection.url && pin.ref === selection.ref)?.resolved_commit;
}

function isHttpsRepository(input: string): boolean {
  if (/[?#\\\p{White_Space}\p{Cc}]/u.test(input)) return false;
  try {
    const url = new URL(input);
    return url.protocol === 'https:' && !!url.hostname && !url.username && !url.password;
  } catch {
    return false;
  }
}

type RepositoryChange = { previous?: RepositorySelection; next: RepositorySelection; hasImage: boolean }
  | { previous: RepositorySelection };

export function stageRepository(value: string, change: RepositoryChange): string {
  const items = repositoryDraft(value);
  if (!items) throw new Error('Check the repository definitions before editing them here.');
  const previous = change.previous;
  const index = previous ? items.findIndex(item => sameEnvironmentValue(item, previous)) : -1;
  if (previous && index < 0) throw new Error('This repository changed while editing. Reopen it to use the current draft.');
  if (!('next' in change)) {
    items.splice(index, 1);
    return JSON.stringify(items, null, 2);
  }

  const { next } = change;
  const { url, ref, destination } = next;
  if (!change.hasImage) throw new Error('Choose an image before adding a repository.');
  if (!isHttpsRepository(url)) throw new Error('Enter an HTTPS repository URL without credentials, query parameters or a fragment.');
  if (ref.startsWith('-') || ref.endsWith('.') || ref.includes('..') || ref.includes('@{')
    || /[\p{White_Space}\p{Cc}~^:?*\[\\]/u.test(ref)
    || ref.split('/').some(part => !part || part.startsWith('.') || part.endsWith('.lock'))) {
    throw new Error('Enter a valid Git ref.');
  }
  if (/[\\\p{Cc}]/u.test(destination) || destination.split('/').some(part => part === '' || part === '.' || part === '..')) {
    throw new Error('Enter a normalized relative path within the workspace.');
  }
  if (items.some(({ destination: other }, itemIndex) => itemIndex !== index
    && (destination === other || destination.startsWith(`${other}/`) || other.startsWith(`${destination}/`)))) {
    throw new Error('Repository destinations overlap. Choose a distinct workspace path.');
  }
  if (index >= 0) items[index] = next;
  else items.push(next);
  return JSON.stringify(items, null, 2);
}
