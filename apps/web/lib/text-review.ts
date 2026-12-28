// Pure rules of the review panel and of the edit forms, so node:test can run them.

import type { TextNote } from "./generated/TextNote";

/**
 * The notes a suggestion answers: the `wrong` ones on the version it was written for, not newer
 * than the suggestion.
 */
export function notesBehind(notes: TextNote[], suggestion: { base_version: number; created_at: number }): TextNote[] {
  return notes.filter(
    (note) => note.vote === "wrong" && note.version === suggestion.base_version && note.created_at <= suggestion.created_at,
  );
}

/**
 * A decision the server refused. Any conflict means the page is behind, also when somebody else had
 * already decided, so whatever shows this text reads it again. Returns the panel's own words for it,
 * or null to show the server's.
 */
export function refusedDecision(failure: { status: number; code: string | null }, onStale?: () => void): string | null {
  if (failure.status !== 409) return null;
  onStale?.();
  return failure.code === "text_changed" ? "Nothing was changed: the text changed meanwhile. Check the suggestion again." : null;
}

/**
 * Typed text over a text that was saved meanwhile: a field the person changed keeps their words,
 * any other field takes the new ones.
 */
export function rebase<K extends string>(
  draft: Record<K, string>,
  before: Record<K, string>,
  after: Record<K, string>,
): Record<K, string> {
  const out = { ...after };
  for (const key of Object.keys(after) as K[]) {
    if (draft[key].trim() !== before[key].trim()) out[key] = draft[key];
  }
  return out;
}

export type SkillText = { title: string; description: string; body: string };

/** An open edit form of a skill. `version` and `base` are what the page showed. */
export type SkillEdit = {
  version: number;
  base: SkillText;
  draft: SkillText & { name: string; change_note: string };
  /** Another version was saved while the form was open. */
  moved: boolean;
};

export function startEdit(skill?: SkillText & { version: number }): SkillEdit {
  const base = { title: skill?.title ?? "", description: skill?.description ?? "", body: skill?.body ?? "" };
  return { version: skill?.version ?? 0, base, draft: { ...base, name: "", change_note: "" }, moved: false };
}

/** The open form after the skill was read again. */
export function moveEdit(edit: SkillEdit, skill: SkillText & { version: number }): SkillEdit {
  if (skill.version === edit.version) return edit;
  const next = startEdit(skill);
  const { name, change_note, ...typed } = edit.draft;
  return { ...next, draft: { ...rebase(typed, edit.base, next.base), name, change_note }, moved: true };
}
