/**
 * What stays on screen when the request for `query` fails: only an answer to that same query, such
 * as after a reload. Rows and counts of another query must not pass for its results.
 */
export function keptAfterFailure<T extends { query: string }>(shown: T | null, query: string): T | null {
  return shown?.query === query ? shown : null;
}

/** What an empty list says. `narrowed` is a chosen scope or any filter. */
export function emptyList({ search, exact, narrowed, pinned }: { search: boolean; exact: boolean; narrowed: boolean; pinned: boolean }) {
  const title = search || narrowed || pinned ? "No memories match" : "No memories yet";
  if (search && exact) return { title, hint: "No exact phrase. Related search uses the usual word matches." };
  if (search) return { title, hint: "Try other words, another scope or fewer filters." };
  if (narrowed) return { title, hint: "Try another scope or remove a filter." };
  return { title, hint: pinned ? "Pin a memory from All." : "Agents save memories as they work." };
}
