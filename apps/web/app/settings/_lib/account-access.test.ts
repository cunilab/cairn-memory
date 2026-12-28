import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import type { Account } from "../../../lib/generated/Account";
import { handleProxy } from "../../../lib/proxy.ts";
import { accessAction, canReceiveProjects, closeRequest, openRequest, statusLabel, withAccount } from "./account-access.ts";

const account = (over: Partial<Account> = {}): Account => ({
  person_id: "person_1",
  email: "teammate@example.org",
  status: "active",
  is_admin: false,
  created_at: 0,
  ...over,
});

test("a row is Active or Closed and offers the matching action, the admin none", () => {
  assert.equal(statusLabel(account()), "Active");
  assert.equal(statusLabel(account({ status: "disabled" })), "Closed");
  assert.equal(accessAction(account()), "close");
  assert.equal(accessAction(account({ status: "disabled" })), "open");
  assert.equal(accessAction(account({ is_admin: true })), null);
  assert.equal(accessAction(account({ is_admin: true, status: "disabled" })), null);
});

test("a closed row does not offer a project transfer", () => {
  assert.equal(canReceiveProjects(account()), true);
  assert.equal(canReceiveProjects(account({ status: "disabled" })), false);
  const page = readFileSync(new URL("../_components/accounts.tsx", import.meta.url), "utf8");
  assert.match(page, /canReceiveProjects\(row\.original\) \? \(\s*<DropdownMenuItem[^\n]*setTransferring/);
});

test("close sends no body and open keeps devices unless the box is ticked", () => {
  assert.deepEqual(closeRequest(account()), ["auth/accounts/person_1/close", { method: "POST" }]);
  assert.deepEqual(openRequest(account(), new FormData()), [
    "auth/accounts/person_1/open",
    { method: "POST", body: '{"disconnect_devices":false}' },
  ]);
  const ticked = new FormData();
  ticked.set("disconnect_devices", "on");
  assert.equal(openRequest(account(), ticked)[1].body, '{"disconnect_devices":true}');
  assert.equal(closeRequest(account({ person_id: "a/b" }))[0], "auth/accounts/a%2Fb/close");
});

test("the console proxy passes both calls to the server", async () => {
  const calls: [string, RequestInit][] = [];
  const fetchImpl = (async (url: URL, init: RequestInit) => {
    calls.push([String(url), init]);
    return Response.json(account());
  }) as unknown as typeof fetch;
  for (const [path, init] of [closeRequest(account()), openRequest(account(), new FormData())]) {
    const request = new Request(`https://console.example.test/api/cairn/${path}`, init);
    const response = await handleProxy(request, path.split("/"), "http://cairn-server:3111", fetchImpl);
    assert.equal(response.status, 200);
  }
  assert.deepEqual(
    calls.map(([url, init]) => [url, init.body]),
    [
      ["http://cairn-server:3111/cairn-memory/auth/accounts/person_1/close", undefined],
      ["http://cairn-server:3111/cairn-memory/auth/accounts/person_1/open", '{"disconnect_devices":false}'],
    ],
  );
});

test("the answered account replaces its row and leaves the others", () => {
  const rows = [account(), account({ person_id: "person_2" })];
  const after = withAccount(rows, account({ status: "disabled" }));
  assert.deepEqual(after.map(statusLabel), ["Closed", "Active"]);
  assert.equal(after[1], rows[1]);
});

test("the page asks first, leaves the checkbox off and updates the row from the answer", () => {
  const page = readFileSync(new URL("../_components/accounts.tsx", import.meta.url), "utf8");
  assert.match(page, /title="Close account"/);
  assert.match(page, /title="Open again"/);
  assert.match(page, /again with the current password\./);
  assert.match(page, /Disconnect all devices of this account/);
  assert.match(page, /Choose this if a device was lost or stolen; each computer must then be connected again\./);
  const checkbox = /<input\s+type="checkbox"[^>]*name="disconnect_devices"[^>]*>/.exec(page)?.[0];
  assert.ok(checkbox);
  assert.doesNotMatch(checkbox, /checked|defaultChecked/i);
  assert.equal(page.match(/withAccount\(current, updated\)/g)?.length, 2);
});

test("the controls are at least 44 px on a phone", () => {
  const page = readFileSync(new URL("../_components/accounts.tsx", import.meta.url), "utf8");
  assert.match(page, /const MENU_ITEM = "min-h-11 /);
  assert.match(page, /className="size-11 sm:size-7"/);
  const dialog = readFileSync(new URL("../../../components/form-dialog.tsx", import.meta.url), "utf8");
  assert.match(dialog, /\[data-slot=button\]\]:min-h-11/);
  assert.match(dialog, /\[data-slot=dialog-close\]\]:size-11/);
});
