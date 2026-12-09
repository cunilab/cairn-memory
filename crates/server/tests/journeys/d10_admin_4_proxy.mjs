// D10-ADMIN-4. The console proxy: after an admin password reset the old cookie and
// the old password are both 401, and the new login is an httpOnly cookie with no
// token in the JSON. The new cookie's stats are only that account's visible rows.
import { handleProxy } from "../../../../apps/web/lib/proxy.ts";

const input = JSON.parse(await new Response(process.stdin).text());
const api = input.api;

function fail(message) {
  console.error(message);
  process.exit(1);
}

async function call(method, path, { cookie, body, search = "" } = {}) {
  const headers = { "content-type": "application/json" };
  if (cookie) headers.cookie = `cairn_token=${encodeURIComponent(cookie)}`;
  const request = new Request(`https://console.test/api/cairn/${path}${search}`, {
    method,
    headers,
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const response = await handleProxy(request, path.split("/"), api);
  const text = await response.text();
  let json = null;
  if (text) {
    try {
      json = JSON.parse(text);
    } catch {
      fail(`${method} ${path} was not JSON: ${text}`);
    }
  }
  return { status: response.status, json, text, setCookie: response.headers.get("set-cookie") };
}

function sessionCookie(setCookie, body) {
  if (!setCookie || !/httponly/i.test(setCookie) || !setCookie.includes("cairn_token=")) {
    fail(`login did not set an httpOnly cairn_token cookie: ${setCookie}`);
  }
  if (body && Object.prototype.hasOwnProperty.call(body, "token")) {
    fail(`login response still contains a token field: ${JSON.stringify(body)}`);
  }
  const match = /cairn_token=([^;]+)/.exec(setCookie);
  if (!match) fail(`cookie header had no cairn_token: ${setCookie}`);
  return decodeURIComponent(match[1]);
}

const adminLogin = await call("POST", "auth/login", {
  body: { email: input.adminEmail, password: input.password },
});
if (adminLogin.status !== 200) fail(`admin login ${adminLogin.status} ${adminLogin.text}`);
const adminCookie = sessionCookie(adminLogin.setCookie, adminLogin.json);

const memberLogin = await call("POST", "auth/login", {
  body: { email: input.memberEmail, password: input.password },
});
if (memberLogin.status !== 200) fail(`member login ${memberLogin.status} ${memberLogin.text}`);
const oldCookie = sessionCookie(memberLogin.setCookie, memberLogin.json);

const accounts = await call("GET", "auth/accounts", { cookie: adminCookie });
if (accounts.status !== 200) fail(`accounts ${accounts.status} ${accounts.text}`);
const member = accounts.json.find((row) => row.email === input.memberEmail);
if (!member) fail("member account missing");

const reset = await call("POST", `auth/accounts/${member.person_id}/password`, {
  cookie: adminCookie,
  body: { password: input.newPassword },
});
if (reset.status !== 204) fail(`reset ${reset.status} ${reset.text}`);

const oldCookieStats = await call("GET", "stats", { cookie: oldCookie });
if (oldCookieStats.status !== 401) {
  fail(`old cookie after reset: ${oldCookieStats.status} ${oldCookieStats.text}`);
}
const oldPassword = await call("POST", "auth/login", {
  body: { email: input.memberEmail, password: input.password },
});
if (oldPassword.status !== 401) {
  fail(`old password after reset: ${oldPassword.status} ${oldPassword.text}`);
}

const fresh = await call("POST", "auth/login", {
  body: { email: input.memberEmail, password: input.newPassword },
});
if (fresh.status !== 200) fail(`new login ${fresh.status} ${fresh.text}`);
const newCookie = sessionCookie(fresh.setCookie, fresh.json);

const stats = await call("GET", "stats", { cookie: newCookie });
if (stats.status !== 200) fail(`stats ${stats.status} ${stats.text}`);
const total = stats.json?.memories?.total;
if (total !== input.expectedTotal) {
  fail(`visible memory count ${total}, expected ${input.expectedTotal}: ${stats.text}`);
}
const scopes = stats.json.memories.by_scope;
for (const [scope, count] of Object.entries(input.expectedScopes)) {
  if (scopes[scope] !== count) {
    fail(`scope ${scope} is ${scopes[scope]}, expected ${count}: ${JSON.stringify(scopes)}`);
  }
}
if (JSON.stringify(stats.json).includes(input.hiddenTitle)) {
  fail("stats included another account's private title");
}
console.log("ok");
