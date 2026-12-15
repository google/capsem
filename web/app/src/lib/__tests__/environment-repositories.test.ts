import { describe, expect, it } from 'vitest';
import { editableFields, environmentChanges, reviewedDraft } from '../models/environment-editor';
import { savedRepositoryCommit, stageRepository } from '../models/environment-repositories';

const project = { url: 'https://git.example/team/project.git', ref: 'refs/heads/main', destination: 'work/project' };
const library = { url: 'https://git.example/team/library.git', ref: 'refs/tags/v1', destination: 'work/library' };
const commit = 'a'.repeat(40);

describe('repository selectors in an editable environment', () => {
  it('reviews the exact selector and leaves unrelated settings and repository order intact', () => {
    const fields = editableFields();
    fields.name = 'workspace';
    fields.image = 'workload';
    fields.sections.variables = '{"PROJECT_MODE":"test"}';
    fields.sections.repositories = JSON.stringify([project, library]);
    const before = reviewedDraft(fields);
    const next = { ...project, ref: 'refs/tags/v2', destination: 'work/current' };
    fields.sections.repositories = stageRepository(fields.sections.repositories, { previous: project, next, hasImage: true });
    const after = reviewedDraft(fields);
    expect(after.repositories).toEqual([next, library]);
    expect(environmentChanges(before, after)).toMatchObject([{ label: 'Repositories' }]);
    expect(environmentChanges(before, after)[0]?.after).toContain('refs/tags/v2');
  });

  it('shows the retained saved commit only for the same URL and ref, including a changed destination', () => {
    const pins = [{ ...project, resolved_commit: commit }];
    expect(savedRepositoryCommit({ ...project, destination: 'elsewhere' }, pins)).toBe(commit);
    expect(savedRepositoryCommit({ ...project, ref: 'main' }, pins)).toBeUndefined();
    expect(savedRepositoryCommit({ ...project, url: library.url }, pins)).toBeUndefined();
  });

  it('keeps other selectors and refuses to remove a changed selection', () => {
    const value = JSON.stringify([project, library]);
    expect(JSON.parse(stageRepository(value, { previous: project }))).toEqual([library]);
    expect(() => stageRepository(value, { previous: { ...project, ref: 'old' } })).toThrow('changed while editing');
    expect(() => stageRepository('{', { previous: project })).toThrow('Check the repository definitions');
  });

  it('requires an OCI image, a plain HTTPS URL, a Git ref and a distinct normalized destination', () => {
    const stage = (next: typeof project, hasImage = true) => stageRepository(JSON.stringify([project]), { next, hasImage });
    expect(() => stage(library, false)).toThrow('Choose an image');
    for (const url of ['http://git.example/repo.git', 'https://git.example/repo.git?auth=example', 'https://user@git.example/repo.git']) {
      expect(() => stage({ ...library, url })).toThrow('HTTPS repository URL');
    }
    expect(() => stage({ ...library, ref: 'two words' })).toThrow('valid Git ref');
    expect(() => stage({ ...library, destination: '../library' })).toThrow('normalized relative path');
    for (const destination of ['work', 'work/project', 'work/project/nested']) {
      expect(() => stage({ ...library, destination })).toThrow('destinations overlap');
    }
    expect(JSON.parse(stage(library))).toEqual([project, library]);
  });
});
