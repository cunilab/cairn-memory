/** What the list says beside the scope badge: the project, or the one place a personal memory applies. */
export function wherePlace(memory: { scope: string; project_name: string | null; applies_here: boolean }): string | null {
  if (memory.scope === "project") return memory.project_name;
  if (memory.scope === "personal" && memory.applies_here && memory.project_name) return `only in ${memory.project_name}`;
  return null;
}

/** Where a memory lives, in one label. */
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
