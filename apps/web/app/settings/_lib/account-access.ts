// Closing and opening an account. Kept free of React and path aliases so node:test can run it.
import type { Account } from "../../../lib/generated/Account";

/** What the page calls the server's `active` and `disabled`. */
export function statusLabel(account: Account): "Active" | "Closed" {
  return account.status === "disabled" ? "Closed" : "Active";
}

/** The one access action a row offers. The admin account cannot be closed. */
export function accessAction(account: Account): "close" | "open" | null {
  if (account.is_admin) return null;
  return account.status === "disabled" ? "open" : "close";
}

/** A closed account cannot be given a project: the server refuses it. */
export function canReceiveProjects(account: Account): boolean {
  return account.status !== "disabled";
}

const path = (account: Account, action: "close" | "open") =>
  `auth/accounts/${encodeURIComponent(account.person_id)}/${action}`;

export function closeRequest(account: Account): [string, RequestInit] {
  return [path(account, "close"), { method: "POST" }];
}

/** `form` is the dialog: an unticked checkbox sends nothing, so devices stay connected. */
export function openRequest(account: Account, form: FormData): [string, RequestInit] {
  return [
    path(account, "open"),
    { method: "POST", body: JSON.stringify({ disconnect_devices: form.has("disconnect_devices") }) },
  ];
}

/** The list with the account the server answered, so the row is right without a reload. */
export function withAccount(rows: Account[], updated: Account): Account[] {
  return rows.map((row) => (row.person_id === updated.person_id ? updated : row));
}
