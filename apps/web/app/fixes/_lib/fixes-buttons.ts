type Fix = { fix_type: "server" | "computer" | "agent" | "report"; status: "pending" | "applying" | "queued" | "waiting" | "done" | "failed" | "resolved" | "ignored" | "expired"; prompt?: string | null };

const ISSUES: Record<string, string> = {
  F1: "Review a project with no saves",
  F2: "Review a stale memory",
  F3: "Review a memory whose files are gone",
  F4: "Reconnect a device",
  F5: "Update an agent",
  F6: "Review project membership",
  F7: "Review a merged memory",
  F8: "Review search setup",
  F9: "Review possible secret exposure",
  F10: "Review a noisy project",
  F11: "Review a repeated phrase",
  F12: "Review an unused memory",
  F13: "Review a lesson agents keep re-learning",
  F14: "Fix a skill or instruction marked wrong",
};

export function issueTitle(detector: string): string {
  return ISSUES[detector] ?? detector;
}

/** `suggestionWaiting`: a suggested change for the text waits for a person, so nobody writes another. */
export function buttonsFor(fix: Fix, suggestionWaiting = false): string[] {
  const buttons = statusButtons(fix);
  // A fix whose text moved has no prompt to copy.
  return suggestionWaiting || fix.prompt === null ? buttons.filter((button) => button !== "Copy prompt") : buttons;
}

function statusButtons(fix: Fix): string[] {
  if (fix.status === "pending") {
    if (fix.fix_type === "agent") return ["Copy prompt", "Mark done", "Ignore"];
    if (fix.fix_type === "report") return ["Ignore"];
    return ["Apply", "Ignore"];
  }
  if (fix.status === "failed") return ["Apply", "Ignore"];
  if (fix.status === "waiting" && fix.fix_type === "agent") return ["Copy prompt", "Mark done", "Ignore"];
  if (fix.status === "queued" && fix.fix_type === "computer") return ["Ignore"];
  return [];
}
