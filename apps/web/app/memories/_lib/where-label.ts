/** Where a memory lives, the same words in the list and the sheet. */
export function whereLabel(memory: {
  scope: string;
  project_name: string | null;
  applies_here: boolean;
}): string {
  if (memory.scope === "global") return "Global";
  if (memory.scope === "project") return memory.project_name ?? "Project";
  if (memory.applies_here && memory.project_name) return `Personal · only in ${memory.project_name}`;
  return "Personal";
}
