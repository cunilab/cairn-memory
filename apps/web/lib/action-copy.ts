export function revokeDeviceImpact(name: string): string {
  return `Revoke ${name}. Its token stops working at once, so any agent using it can no longer read or write memory. Revoking cannot be undone; create a new device to reconnect an agent. The memories it already captured stay on your account.`;
}

export function rotateDeviceImpact(name: string): string {
  return `Rotate the token for ${name}. The old token stops working at once, so any agent still using it can no longer read or write memory until you give it the new token. The new token is shown once and cannot be retrieved later.`;
}

export function forgetMemoryImpact({ title, kind, status }: { title: string; kind: string; status: string }): string {
  // Handoffs are not versions of each other: forgetting the current one uses the one it replaced again.
  const goes = kind !== "handoff"
    ? "Agents and search will no longer see it or its older versions."
    : status === "active"
      ? "Only this handoff goes, and the one before it, if there is one, is used again."
      : "Only this handoff goes.";
  return `Forget '${title}'? ${goes} Cairn keeps the record as history.`;
}
