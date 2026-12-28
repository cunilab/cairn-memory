import type { UsageView } from "@/lib/generated/UsageView";

/**
 * Two counts about different people, so they are never merged or added. One open can be in both.
 *
 * `pushed` and `push_used` are the signed-in person's: how often Cairn showed the memory by itself,
 * and how often it was used after that. A use is an open, a replacement, a vote (a wrong one counts
 * only in the session that showed it), or the error it was shown for not coming back, which is a
 * guess and not proof.
 *
 * `fetched` counts opens and replacements by the agents of everyone who can read the memory.
 */
export function usageLabel(usage: Pick<UsageView, "fetched" | "pushed" | "push_used">): string {
  const times = (count: number) => `${count.toLocaleString("en")}×`;
  const used = usage.push_used > 0 ? `used ${times(usage.push_used)}` : null;
  const opened = usage.fetched > 0 ? `opened ${times(usage.fetched)}` : null;
  if (usage.pushed > 0) {
    const shown = `Shown ${times(usage.pushed)}`;
    const own = used ? `${shown}, ${used}` : shown;
    if (opened) return `${own} · ${opened}`;
    return used ? own : `${shown} · never used`;
  }
  // No showing on record: give what there is, and nothing about showings.
  const parts = [used, opened].filter((part) => part !== null).join(" · ");
  return parts ? parts[0].toUpperCase() + parts.slice(1) : "Never used";
}
