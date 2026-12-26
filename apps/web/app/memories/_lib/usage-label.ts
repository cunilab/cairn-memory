import type { UsageView } from "@/lib/generated/UsageView";

/**
 * How often Cairn showed a memory to your agents, and how often one used it. A use is a fetch, a
 * replacement, or an automatic card that was opened, marked helpful or stopped an error.
 */
export function usageLabel(usage: Pick<UsageView, "fetched" | "pushed" | "push_used">): string {
  const used = Math.max(usage.fetched, usage.push_used);
  if (usage.pushed === 0) return used === 0 ? "Never used" : `Used ${used.toLocaleString("en")}×`;
  return `Shown ${usage.pushed.toLocaleString("en")}× · ${used === 0 ? "never used" : `used ${used.toLocaleString("en")}×`}`;
}
