import type { AgentInstructions } from "./generated/AgentInstructions";
import type { InstructionSource } from "./generated/InstructionSource";

/** The longest text the server stores per field, in bytes (the server checks it too). */
export const MAX_INSTRUCTION_BYTES = 600;

export const SOURCE_LABEL: Record<InstructionSource, string> = {
  project: "this project's override",
  global: "the global text",
  default: "the built-in default",
};

/** UTF-8 bytes of the text as the server counts them (it trims first). */
export function byteLength(text: string): number {
  return new TextEncoder().encode(text.trim()).length;
}

/** "123 / 600 bytes", or how far over the limit the text is. */
export function byteCounter(text: string, max: number = MAX_INSTRUCTION_BYTES): string {
  const used = byteLength(text);
  return used > max ? `${used} / ${max} bytes (${used - max} over)` : `${used} / ${max} bytes`;
}

export function overLimit(text: string, max: number = MAX_INSTRUCTION_BYTES): boolean {
  return byteLength(text) > max;
}

/** What the hook appends to the session brief, exactly: the brief, a newline, the text. */
export function sampleStart(text: string): string {
  return `Cairn session brief …\n${text.trim()}`;
}

/** What the agent is told at Stop: `{files}` becomes the number of edited files. */
export function sampleStop(text: string, files: number = 3): string {
  return text.trim().replaceAll("{files}", String(files));
}

/** The short name of each field: in `versions`, and after `instruction:`. */
export const SHORT_NAME = { session_instruction: "session", stop_nudge: "stop", chat_instruction: "chat" } as const;

export type FieldKey = keyof typeof SHORT_NAME;
const FIELD_KEYS = Object.keys(SHORT_NAME) as FieldKey[];

/** The editor: what the page showed, what is in the boxes, and which box another save overtook. */
export type InstructionForm = {
  data: AgentInstructions;
  draft: Record<FieldKey, string>;
  moved: Partial<Record<FieldKey, boolean>>;
};

/**
 * The editor after the texts were read again. Typed text that was not saved stays, and a box whose
 * saved text has a new version says so. `saved` are the fields this person just saved.
 */
export function adoptInstructions(
  current: InstructionForm | null,
  data: AgentInstructions,
  saved: FieldKey[] = [],
): InstructionForm {
  const draft = { session_instruction: "", stop_nudge: "", chat_instruction: "" };
  const moved: InstructionForm["moved"] = {};
  for (const key of FIELD_KEYS) {
    const field = data[key];
    if (!field) continue;
    const before = current?.data[key];
    const typed = before && !saved.includes(key) && current.draft[key].trim() !== (before.own ?? "");
    draft[key] = typed ? current.draft[key] : (field.own ?? "");
    if (typed && draft[key].trim() !== (field.own ?? "")) {
      moved[key] = current.moved[key] || field.version !== before.version;
    }
  }
  return { data, draft, moved };
}

/** The `versions` of a save: the version the page showed of every field it changes. */
export function shownVersions(data: AgentInstructions, keys: FieldKey[]): Record<string, number> {
  return Object.fromEntries(keys.flatMap((key) => {
    const field = data[key];
    return field ? [[SHORT_NAME[key], field.version]] : [];
  }));
}

/** A change to send: only the fields whose text differs from what is saved. Empty clears. */
export function changedFields<Key extends string>(
  draft: Record<Key, string>,
  saved: Record<Key, string | null>,
): Partial<Record<Key, string>> {
  const out: Partial<Record<Key, string>> = {};
  for (const key of Object.keys(draft) as Key[]) {
    if (draft[key].trim() !== (saved[key] ?? "")) out[key] = draft[key].trim();
  }
  return out;
}
