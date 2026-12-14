// The extension's protocol client against the real server, with plain Node:
//
//     BLAZE=/path/to/blaze node --test vscode-blaze/test/client.test.js
//
// tests/vscode_client.rs runs this under `cargo test` when Node is installed.
"use strict";

const test = require("node:test");
const assert = require("node:assert/strict");
const { LanguageClient } = require("../client.js");

const BLAZE = process.env.BLAZE || "blaze";

// Every client a test starts is killed afterwards, pass or fail: a live server
// would otherwise keep this process from exiting after a failed assertion.
const started = [];
test.afterEach(() => {
  started.splice(0).forEach((client) => client.kill());
});

/** A started, initialized client, and the diagnostics it has been sent. */
async function connect() {
  const published = [];
  const waiters = [];
  const client = new LanguageClient(BLAZE, ["lsp"], {
    onNotification(method, params) {
      if (method !== "textDocument/publishDiagnostics") return;
      published.push(params);
      waiters.splice(0).forEach((wake) => wake());
    },
  });
  started.push(client);
  await client.start();
  const init = await client.request("initialize", { processId: process.pid, rootUri: null, capabilities: {} });
  client.notify("initialized", {});
  const nextDiagnostics = () =>
    new Promise((resolve) => {
      const seen = published.length;
      const check = () => (published.length > seen ? resolve(published[published.length - 1]) : waiters.push(check));
      check();
    });
  return { client, init, nextDiagnostics };
}

test("initialize reports what the server can do", async () => {
  const { client, init } = await connect();
  assert.equal(init.serverInfo.name, "blaze-lsp");
  assert.equal(init.capabilities.textDocumentSync, 1);
  assert.equal(init.capabilities.documentSymbolProvider, true);
  assert.equal(init.capabilities.definitionProvider, true);
  await client.stop();
});

test("diagnostics, the outline, and go-to-definition over one session", async () => {
  const { client, nextDiagnostics } = await connect();
  const uri = "file:///work/app.bl";

  // Non-ASCII text, so the byte-counted framing is exercised in both directions.
  let waiting = nextDiagnostics();
  client.notify("textDocument/didOpen", {
    textDocument: { uri, languageId: "blaze", version: 1, text: 'name = "é"\nprint(nmae)\n' },
  });
  let published = await waiting;
  assert.equal(published.uri, uri);
  assert.equal(published.diagnostics.length, 1);
  assert.equal(published.diagnostics[0].message, "'nmae' is not defined; did you mean 'name'?");
  assert.deepEqual(published.diagnostics[0].range.start, { line: 1, character: 0 });

  waiting = nextDiagnostics();
  const text = "LIMIT = 3\ndef twice(n) {\n    return n * LIMIT\n}\nprint(twice(2))\n";
  client.notify("textDocument/didChange", { textDocument: { uri, version: 2 }, contentChanges: [{ text }] });
  published = await waiting;
  assert.deepEqual(published.diagnostics, []);

  const symbols = await client.request("textDocument/documentSymbol", { textDocument: { uri } });
  assert.deepEqual(
    symbols.map((s) => [s.name, s.kind]),
    [
      ["LIMIT", 13],
      ["twice", 12],
    ],
  );

  const found = await client.request("textDocument/definition", {
    textDocument: { uri },
    position: { line: 4, character: 7 },
  });
  assert.equal(found.uri, uri);
  assert.deepEqual(found.range.start, { line: 1, character: 4 });

  // A builtin has no definition to go to.
  const none = await client.request("textDocument/definition", {
    textDocument: { uri },
    position: { line: 4, character: 1 },
  });
  assert.equal(none, null);

  const hover = await client.request("textDocument/hover", {
    textDocument: { uri },
    position: { line: 4, character: 7 },
  });
  assert.ok(hover && hover.contents && hover.contents.value.includes("def twice"), "expected hover signature");

  await client.stop();
});

test("an unknown request is an error, and the server carries on", async () => {
  const { client } = await connect();
  await assert.rejects(client.request("textDocument/moniker", {}), (error) => error.code === -32601);
  const symbols = await client.request("textDocument/documentSymbol", { textDocument: { uri: "file:///none.bl" } });
  assert.deepEqual(symbols, []);
  await client.stop();
});

test("a server that cannot be started is reported, not hung on", async () => {
  const client = new LanguageClient("/nonexistent/blaze", ["lsp"]);
  await assert.rejects(client.start());
  await assert.rejects(client.request("initialize", {}));
});

test("a server that exits fails whatever was waiting on it", async () => {
  const exited = new Promise((resolve) => {
    const client = new LanguageClient(BLAZE, ["lsp"], { onExit: (code) => resolve(code) });
    started.push(client);
    client.start().then(() => client.notify("exit", null));
  });
  // `exit` without `shutdown` is an error exit, as the protocol requires.
  assert.equal(await exited, 1);
});

test("blaze/setTarget dynamically switches diagnostics and completions", async () => {
  const { client, nextDiagnostics } = await connect();
  const uri = "file:///work/target_switch.bl";

  let waiting = nextDiagnostics();
  client.notify("textDocument/didOpen", {
    textDocument: { uri, languageId: "blaze", version: 1, text: "import os\ndef f(x) { return [x] }\n" },
  });
  let published = await waiting;
  assert.deepEqual(published.diagnostics, []);

  waiting = nextDiagnostics();
  client.notify("blaze/setTarget", { target: "rp2040" });
  published = await waiting;
  assert.ok(published.diagnostics.length > 0, "expected rp2040 freestanding/import diagnostics");

  const comps = await client.request("textDocument/completion", {
    textDocument: { uri },
    position: { line: 1, character: 0 },
  });
  assert.ok(comps.some((c) => c.label === "volatile_read"), "expected rp2040 target completions");

  waiting = nextDiagnostics();
  client.notify("blaze/setTarget", { target: "vm" });
  published = await waiting;
  assert.deepEqual(published.diagnostics, []);

  await client.stop();
});
