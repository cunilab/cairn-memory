/** Summary line above the sessions table, with the current filter. */
export function summaryLine(total: number, withHandoff: number, withSaves: number, showNoActivity: boolean): string {
  const included = showNoActivity ? " (includes sessions with no activity)" : " with activity";
  const noun = total === 1 ? "session" : "sessions";
  return `${total} ${noun}${included}, ${withHandoff} with a handoff, ${withSaves} with saves`;
}

/** Whether the session has saves (notes created during distill or saves during the session). */
export function hasSaves(session: { notes_written?: number | null; agent_saves?: number }): boolean {
  return (session.notes_written ?? 0) > 0 || (session.agent_saves ?? 0) > 0;
}

export function hasHandoff(session: { handoff_outcome?: string | null }): boolean {
  return session.handoff_outcome === "written";
}

/** "open" while the session runs; "not processed" when it ended but was never distilled (sessions from before 0.1.9). */
export function renderOutcomeStatus(session: {
  distilled_at?: number | null;
  ended_at?: number | null;
}): "open" | "not processed" | null {
  if (session.ended_at === null || session.ended_at === undefined) {
    return "open";
  }
  if (session.distilled_at === null || session.distilled_at === undefined) {
    return "not processed";
  }
  return null;
}

const WHY_NONE_LABELS: Record<string, string> = {
  no_edits: "no edits",
  no_typed_lines: "no decision lines",
  no_test_runs: "no test runs",
  no_fixed_failures: "no fixed failures",
  all_duplicates: "all duplicates",
  all_forgotten: "all matched forgotten notes",
  automated: "automated",
};

/** Formats why_none codes into human-readable label string. */
export function formatWhyNone(codes: string[] | null | undefined): string {
  if (!codes || codes.length === 0) return "—";
  return codes.map((code) => WHY_NONE_LABELS[code] ?? code.replaceAll("_", " ")).join(", ");
}
