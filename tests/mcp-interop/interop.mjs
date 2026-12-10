// Drives a running Memex server with the official MCP TypeScript SDK — the
// client library MCP hosts are built on — to check that discovery, dynamic
// client registration, PKCE, token exchange, refresh and the tools all
// interoperate. The only non-standard part is the "browser": instead of a
// person clicking on the consent screen, the script calls the same API the
// screen calls.
//
// Usage: node interop.mjs <base url> <admin setup key>
//        node interop.mjs --local <entry address of the desktop core>
//
// With --local the instance is the desktop app in Local mode: the client
// connects to the device's endpoint for AI assistants, and the "user"
// approves in the app (its private API) instead of in the browser.

import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StreamableHTTPClientTransport } from "@modelcontextprotocol/sdk/client/streamableHttp.js";
import { UnauthorizedError } from "@modelcontextprotocol/sdk/client/auth.js";
import assert from "node:assert/strict";

const [first, second] = process.argv.slice(2);
if (!first || !second) {
  console.error("usage: node interop.mjs <base url> <admin setup key>\n       node interop.mjs --local <entry address of the desktop core>");
  process.exit(2);
}
const local = first === "--local";
const key = local ? "" : second;
// Where the first-party session talks: the server, or the app's own address.
const app = local ? new URL(second).origin : first;
// Where the MCP client connects. In Local mode, known once AI access is on.
let base = local ? "" : first;
const REDIRECT = "http://127.0.0.1:53999/callback";

// ----- a minimal first-party session (what the web UI does) ---------------
let cookie = local ? `memex_desktop=${new URL(second).searchParams.get("secret")}` : "";
async function api(method, path, body, raw) {
  const res = await fetch(`${app}/api/v1${path}`, {
    method,
    headers: { cookie, origin: app, ...(raw ? {} : { "content-type": "application/json" }) },
    body: raw ? body : body ? JSON.stringify(body) : undefined,
  });
  const set = res.headers.get("set-cookie");
  if (set) cookie = set.split(";")[0];
  const text = await res.text();
  if (!res.ok) throw new Error(`${method} ${path} → ${res.status} ${text}`);
  return text ? JSON.parse(text) : null;
}

if (local) {
  await api("POST", "/desktop/connect", { mode: "local", name: "Ada" });
  const off = await fetch(`${app}/mcp`, { method: "POST", headers: { cookie } });
  assert.equal(off.status, 404, "the app's own address never serves MCP");
  const ai = await api("POST", "/desktop/ai", { enabled: true });
  assert.match(ai.url, /^http:\/\/127\.0\.0\.1:\d+\/mcp$/);
  base = ai.url.replace(/\/mcp$/, "");
} else {
  await api("POST", "/auth/bootstrap", { key, email: "admin@example.test", name: "Ada", password: "a-long-password" });
}
const { brain } = await api("POST", "/brains", { name: "Agency" });
await api("PUT", `/brains/${brain.id}/files/Clients/brief.md`, "# Brief\n\nSee [[contract]].\n", true);
await api("PUT", `/brains/${brain.id}/files/Clients/contract.md`, "# Contract\n\nSigned.\n", true);
await api("PUT", `/brains/${brain.id}/files/Finance/budget.md`, "# Budget\n\nconfidential-figure\n", true);
// The profile note is at the root of the brain, outside the folder shared below.
await api("PUT", `/brains/${brain.id}/files/Profile.md`, "# Profile\n\nAda runs an agency.\n", true);

// ----- the OAuth provider an MCP host implements --------------------------
let consentRestrictions = [{ brain_id: brain.id, path: "Clients", level: "editor" }];
const store = { client: undefined, tokens: undefined, verifier: undefined, code: undefined };
const provider = {
  get redirectUrl() { return REDIRECT; },
  get clientMetadata() {
    return {
      client_name: "Interop Test Host",
      redirect_uris: [REDIRECT],
      grant_types: ["authorization_code", "refresh_token"],
      response_types: ["code"],
      token_endpoint_auth_method: "none",
    };
  },
  clientInformation: () => store.client,
  saveClientInformation: (c) => { store.client = c; },
  tokens: () => store.tokens,
  saveTokens: (t) => { store.tokens = t; },
  saveCodeVerifier: (v) => { store.verifier = v; },
  codeVerifier: () => store.verifier,
  // The "browser": the user reviews the consent screen and approves.
  async redirectToAuthorization(url) {
    assert.equal(url.origin, new URL(base).origin, "authorization endpoint must be on the instance");
    assert.equal(url.pathname, "/oauth/authorize");
    const params = Object.fromEntries(url.searchParams);
    assert.equal(params.code_challenge_method, "S256");
    const back = new URL(local ? await approveInTheApp(url) : await approveInTheBrowser(url, params));
    assert.equal(back.origin + back.pathname, REDIRECT);
    assert.equal(back.searchParams.get("state") ?? "", params.state ?? "");
    store.code = back.searchParams.get("code");
    assert.ok(store.code, "authorization code expected");
  },
};

async function approveInTheBrowser(url, params) {
  const info = await api("GET", `/oauth/consent?${url.searchParams}`);
  assert.equal(info.client.name, "Interop Test Host");
  assert.equal(info.client.redirect_host, "127.0.0.1");
  const decision = await api("POST", "/oauth/consent", { params, approve: true, restrictions: consentRestrictions });
  return decision.redirect;
}

// Local mode: the browser only waits; the request is approved in the app,
// and the browser page then leads back to the client.
async function approveInTheApp(url) {
  const sent = await fetch(url, { redirect: "manual" });
  assert.equal(sent.status, 303);
  const waiting = sent.headers.get("location");
  assert.match(waiting, /^\/oauth\/authorize\/wait\?request=/);
  assert.equal(sent.headers.get("set-cookie"), null, "the browser gets no session");
  const { requests } = await api("GET", "/desktop/ai");
  assert.equal(requests.length, 1);
  assert.equal(requests[0].client_name, "Interop Test Host");
  const info = await api("GET", `/desktop/ai/requests/${requests[0].id}`);
  assert.equal(info.client.redirect_host, "127.0.0.1");
  const decision = await api("POST", `/desktop/ai/requests/${requests[0].id}`, { approve: true, restrictions: consentRestrictions });
  assert.equal(decision.decision, "approved");
  const collected = await fetch(`${base}${waiting}&held=1`, { redirect: "manual" });
  assert.equal(collected.status, 303);
  return collected.headers.get("location");
}

async function connect() {
  const client = new Client({ name: "interop", version: "1.0.0" });
  let transport = new StreamableHTTPClientTransport(new URL(`${base}/mcp`), { authProvider: provider });
  try {
    await client.connect(transport);
  } catch (e) {
    if (!(e instanceof UnauthorizedError)) throw e;
    // The SDK discovered the authorization server from the 401 challenge,
    // registered itself and sent the "user" to the consent screen.
    await transport.finishAuth(store.code);
    transport = new StreamableHTTPClientTransport(new URL(`${base}/mcp`), { authProvider: provider });
    await client.connect(transport);
  }
  return client;
}

const text = (result) => result.content.map((c) => c.text ?? "").join("\n");
const step = (name) => console.log(`ok - ${name}`);

const client = await connect();
assert.ok(store.client?.client_id, "dynamic client registration should have happened");
assert.ok(store.tokens?.access_token && store.tokens?.refresh_token);
step("discovery, dynamic registration, PKCE authorization and token exchange");

assert.equal(client.getServerVersion().name, "memex");
assert.match(client.getInstructions() ?? "", /brain/i);
// The server presents itself as the user's memory, to any client, and says how to write.
for (const word of [/long-term memory/, /list_brains/, /`profile`/, /`search`/, /archive_note/, /pinned/])
  assert.match(client.getInstructions(), word);
const { tools } = await client.listTools();
assert.deepEqual(
  tools.map((t) => t.name).sort(),
  ["append_note", "archive_note", "create_brain", "create_folder", "delete_path", "edit_note", "get_links", "list_brains", "list_directory",
   "move_path", "read_note", "recent_changes", "search", "write_note"],
);
for (const t of tools) assert.equal(t.inputSchema.type, "object", `${t.name} has an object schema`);
step("initialize and tools/list");

const call = (name, args) => client.callTool({ name, arguments: args });
let r = await call("list_brains", {});
assert.match(text(r), /Agency/);
assert.equal((r.structuredContent ?? JSON.parse(text(r))).brains[0].profile, undefined, "a profile note outside the consent is not announced");
r = await call("list_directory", { brain: brain.slug, recursive: true });
assert.match(text(r), /Clients\/brief\.md/);
assert.doesNotMatch(text(r), /Finance/, "folders outside the consent must be invisible");
r = await call("read_note", { brain: brain.slug, path: "Clients/brief.md" });
assert.match(text(r), /See \[\[contract\]\]/);
const hash = (r.structuredContent ?? JSON.parse(text(r))).hash;
r = await call("read_note", { brain: brain.slug, path: "Finance/budget.md" });
assert.equal(r.isError, true, "reading outside the consent must fail");
r = await call("search", { brain: brain.slug, query: "confidential-figure" });
assert.doesNotMatch(text(r), /budget/);
// Semantic search is off on a fresh instance: `search` says it ran on keywords only.
assert.equal((r.structuredContent ?? JSON.parse(text(r))).mode, "keyword");
r = await call("search", { brain: brain.slug, query: "contract", neighbors: 5 });
assert.match(text(r), /Clients\/brief\.md/);
assert.doesNotMatch(text(r), /Finance|budget/, "search must not reach outside the consent");
r = await call("read_note", { brain: brain.slug, path: "Clients/brief.md", outline: true });
assert.ok(Array.isArray((r.structuredContent ?? JSON.parse(text(r))).outline));
r = await call("read_note", { brain: brain.slug, path: "Finance/budget.md", outline: true });
assert.equal(r.isError, true, "outlining outside the consent must fail");
step("reads are limited to the folders ticked on the consent screen");

r = await call("write_note", { brain: brain.slug, path: "Clients/brief.md", content: "# Brief\n\nUpdated.\n", expected_hash: hash });
assert.notEqual(r.isError, true, text(r));
r = await call("write_note", { brain: brain.slug, path: "Clients/brief.md", content: "stale", expected_hash: hash });
assert.equal(r.isError, true, "a stale expected_hash must be refused");
r = await call("edit_note", { brain: brain.slug, path: "Clients/brief.md", old_text: "Updated.", new_text: "Updated by the AI. [[contract]]" });
assert.notEqual(r.isError, true, text(r));
r = await call("append_note", { brain: brain.slug, path: "Clients/log.md", content: "first line" });
assert.notEqual(r.isError, true, text(r));
r = await call("create_folder", { brain: brain.slug, path: "Clients/Archive" });
assert.notEqual(r.isError, true, text(r));
r = await call("move_path", { brain: brain.slug, from: "Clients/log.md", to: "Clients/Archive/log.md" });
assert.notEqual(r.isError, true, text(r));
r = await call("archive_note", { brain: brain.slug, path: "Clients/Archive/log.md" });
assert.notEqual(r.isError, true, text(r));
r = await call("search", { brain: brain.slug, query: "first line" });
assert.doesNotMatch(text(r), /log\.md/, "an archived note is left out of search");
r = await call("search", { brain: brain.slug, query: "first line", include_archived: true });
assert.match(text(r), /Clients\/Archive\/log\.md/);
r = await call("search", { brain: brain.slug, query: "first line", include_archived: true, folder: "Clients/Archive" });
assert.match(text(r), /Clients\/Archive\/log\.md/, "found in its folder");
r = await call("search", { brain: brain.slug, query: "first line", include_archived: true, folder: "Clients/Arch" });
assert.doesNotMatch(text(r), /log\.md/, "a folder is a whole path segment");
r = await call("read_note", { brain: brain.slug, path: "Clients/Archive/log.md" });
assert.equal((r.structuredContent ?? JSON.parse(text(r))).archived, true);
r = await call("archive_note", { brain: brain.slug, path: "Clients/Archive/log.md", archived: false });
assert.notEqual(r.isError, true, text(r));
r = await call("archive_note", { brain: brain.slug, path: "Clients/brief.md", text: "Updated by the AI." });
assert.notEqual(r.isError, true, text(r));
r = await call("read_note", { brain: brain.slug, path: "Clients/brief.md" });
assert.doesNotMatch((r.structuredContent ?? JSON.parse(text(r))).content, /Updated by the AI/);
assert.equal((r.structuredContent ?? JSON.parse(text(r))).archived_passages, 1);
r = await call("archive_note", { brain: brain.slug, path: "Clients/brief.md", text: "Updated by the AI.", archived: false });
assert.notEqual(r.isError, true, text(r));
r = await call("archive_note", { brain: brain.slug, path: "Clients/brief.md", pinned: true });
assert.equal((r.structuredContent ?? JSON.parse(text(r))).pinned, true);
r = await call("read_note", { brain: brain.slug, path: "Clients/brief.md" });
assert.equal((r.structuredContent ?? JSON.parse(text(r))).pinned, true);
r = await call("archive_note", { brain: brain.slug, path: "Clients/brief.md" });
assert.equal(r.isError, true, "a pinned note must not be archived");
assert.match(text(r), /error-pinned/);
r = await call("archive_note", { brain: brain.slug, path: "Clients/brief.md", pinned: false });
assert.notEqual(r.isError, true, text(r));
r = await call("archive_note", { brain: brain.slug, path: "Finance/budget.md" });
assert.equal(r.isError, true, "archiving outside the consent must fail");
r = await call("get_links", { brain: brain.slug, path: "Clients/contract.md" });
assert.match(text(r), /Clients\/brief\.md/);
r = await call("recent_changes", { brain: brain.slug, limit: 5 });
assert.match(text(r), /Interop Test Host/);
r = await call("delete_path", { brain: brain.slug, path: "Clients/Archive" });
assert.notEqual(r.isError, true, text(r));
r = await call("write_note", { brain: brain.slug, path: "Finance/x.md", content: "nope" });
assert.equal(r.isError, true, "writing outside the consent must fail");
step("all write tools, with conflict detection and attribution");

const history = await api("GET", `/brains/${brain.id}/history/Clients/brief.md`);
assert.equal(history.changes[0].via, "mcp");
assert.equal(history.changes[0].client, "Interop Test Host");
assert.equal(history.changes[0].author_name, "Ada");
step("changes are attributed to the user and the client");

// Refresh: expire the access token client-side and let the SDK refresh.
const oldAccess = store.tokens.access_token;
store.tokens = { ...store.tokens, access_token: "expired-or-unknown" };
const client2 = await connect();
assert.notEqual(store.tokens.access_token, "expired-or-unknown");
assert.notEqual(store.tokens.access_token, oldAccess);
r = await client2.callTool({ name: "list_brains", arguments: {} });
assert.match(text(r), /Agency/);
step("refresh token rotation through the SDK");

// Revocation from the app ("Connected AIs").
const { authorizations } = await api("GET", "/me/authorizations");
assert.equal(authorizations.length, 1);
await api("DELETE", `/me/authorizations/${authorizations[0].id}`);
const res = await fetch(`${base}/mcp`, {
  method: "POST",
  headers: { authorization: `Bearer ${store.tokens.access_token}`, "content-type": "application/json", accept: "application/json, text/event-stream" },
  body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/list" }),
});
assert.equal(res.status, 401);
assert.match(res.headers.get("www-authenticate") ?? "", /resource_metadata=/);
step("revoking the connection kills its tokens");

await client.close().catch(() => {});
await client2.close().catch(() => {});
console.log(`\nMCP interoperability${local ? " (desktop app, Local mode)" : ""}: all checks passed`);
