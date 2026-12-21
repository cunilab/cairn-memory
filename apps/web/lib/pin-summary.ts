import type { PinSummary } from "@/lib/generated/PinSummary";

export function pinFitText(summary: Pick<PinSummary, "shown" | "not_shown">): string {
  return `Always · ${summary.shown} shown, ${summary.not_shown} omitted`;
}
