import type { Scope } from "@/lib/generated/Scope";

/** The scopes in list order, each with who can read it. */
export const SCOPES: { value: Scope; label: string; hint: string }[] = [
  { value: "personal", label: "Personal", hint: "Only you can read these." },
  { value: "project", label: "Project", hint: "Members of the project can read these, and so can whoever wrote one." },
  { value: "global", label: "Global", hint: "Everyone on this server can read these." },
];

/** The rows of a grouped page, one group per scope that has rows, in list order. */
export function groupByScope<T extends { scope: Scope }>(rows: T[]) {
  return SCOPES.map((scope) => ({ ...scope, rows: rows.filter((row) => row.scope === scope.value) })).filter(
    (group) => group.rows.length > 0,
  );
}
