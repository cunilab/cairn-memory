// Pure text comparison and sizes for the review of a suggested change, so node:test can run them.

/** A `gap` is in neither text: it keeps removed words from touching the added ones. */
export type Part = { kind: "same" | "removed" | "added" | "gap"; text: string };

/** Short texts are compared word by word, long ones line by line. */
const WORD_DIFF_MAX = 4_000;
/** The largest comparison table; past it the two texts are shown whole. */
const TABLE_MAX = 4_000_000;

function tokens(text: string, words: boolean): string[] {
  return (words ? text.split(/(\s+)/) : text.split(/(?<=\n)/)).filter((token) => token !== "");
}

/** What has to be removed from `before` and added to it to get `after`, in reading order. */
export function diffText(before: string, after: string): Part[] {
  const words = before.length <= WORD_DIFF_MAX && after.length <= WORD_DIFF_MAX;
  const a = tokens(before, words);
  const b = tokens(after, words);
  const parts: Part[] = [];
  const push = (kind: Part["kind"], text: string) => {
    const last = parts.at(-1);
    if (last?.kind === kind) last.text += text;
    else if (text) parts.push({ kind, text });
  };
  if (a.length * b.length > TABLE_MAX) {
    push("removed", before);
    push("added", after);
    return oldThenNew(parts, words);
  }
  // common[i][j]: the longest common run of a[i..] and b[j..].
  const common = Array.from({ length: a.length + 1 }, () => new Uint32Array(b.length + 1));
  for (let i = a.length - 1; i >= 0; i--) {
    for (let j = b.length - 1; j >= 0; j--) {
      common[i][j] = a[i] === b[j] ? common[i + 1][j + 1] + 1 : Math.max(common[i + 1][j], common[i][j + 1]);
    }
  }
  let i = 0;
  let j = 0;
  while (i < a.length || j < b.length) {
    if (i < a.length && j < b.length && a[i] === b[j]) {
      push("same", a[i]);
      i++;
      j++;
    } else if (i < a.length && (j === b.length || common[i + 1][j] >= common[i][j + 1])) {
      push("removed", a[i++]);
    } else {
      push("added", b[j++]);
    }
  }
  return oldThenNew(parts, words);
}

/**
 * Shows each changed place as the whole old run, then the whole new one. Words replaced next to
 * each other would else alternate, and a removed word would touch the added one.
 */
function oldThenNew(parts: Part[], words: boolean): Part[] {
  const out: Part[] = [];
  let removed = "";
  let added = "";
  const flush = () => {
    if (removed) out.push({ kind: "removed", text: removed });
    if (removed && added && !/\s$/.test(removed) && !/^\s/.test(added)) {
      out.push({ kind: "gap", text: words ? " " : "\n" });
    }
    if (added) out.push({ kind: "added", text: added });
    removed = added = "";
  };
  parts.forEach((part, index) => {
    if (part.kind === "removed") removed += part.text;
    else if (part.kind === "added") added += part.text;
    else {
      // A blank inside one line, between two changes that both take and give, joins them.
      let next = index + 1;
      while (next < parts.length && parts[next].kind !== "same") next++;
      const following = parts.slice(index + 1, next);
      const has = (kind: Part["kind"]) => following.some((other) => other.kind === kind);
      const joins = /^[^\S\n]+$/.test(part.text) && (removed || added) && following.length > 0
        && (removed || has("removed")) && (added || has("added"));
      if (joins) {
        removed += part.text;
        added += part.text;
      } else {
        flush();
        out.push(part);
      }
    }
  });
  flush();
  return out;
}

export function byteSize(text: string): number {
  return new TextEncoder().encode(text).length;
}

/** About four bytes of English text make one token. */
export function tokenEstimate(bytes: number): number {
  return Math.ceil(bytes / 4);
}

export function sizeChange(before: string, after: string): string {
  const from = byteSize(before);
  const to = byteSize(after);
  const delta = to - from;
  const sign = delta > 0 ? "+" : delta < 0 ? "−" : "±";
  return `${from} → ${to} bytes (about ${tokenEstimate(from)} → ${tokenEstimate(to)} tokens, ${sign}${Math.abs(delta)} bytes)`;
}

export function isLonger(before: string, after: string): boolean {
  return byteSize(after) > byteSize(before);
}
