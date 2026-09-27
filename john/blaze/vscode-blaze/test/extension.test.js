// extension.js and convert.js without VS Code: a stand-in `vscode` module that
// records what the extension registers, driven like the editor would drive it,
// against the real `blaze lsp`.
//
//     BLAZE=/path/to/blaze node --test vscode-blaze/test/extension.test.js
//
// VS Code's own rendering is the only part this does not reach.
"use strict";

const test = require("node:test");
const assert = require("node:assert/strict");
const Module = require("module");

const BLAZE = process.env.BLAZE || "blaze";

// --- A stand-in for the parts of the `vscode` API the extension uses --------

class Range {
  constructor(startLine, startCharacter, endLine, endCharacter) {
    this.start = { line: startLine, character: startCharacter };
    this.end = { line: endLine, character: endCharacter };
  }
}
class Diagnostic {
  constructor(range, message, severity) {
    Object.assign(this, { range, message, severity });
  }
}
class DocumentSymbol {
  constructor(name, detail, kind, range, selectionRange) {
    Object.assign(this, { name, detail, kind, range, selectionRange, children: [] });
  }
}
class Location {
  constructor(uri, range) {
    Object.assign(this, { uri, range });
  }
}
const Uri = { parse: (text) => ({ text, toString: () => text }) };
class WorkspaceEdit {
  constructor() {
    this.edits = [];
  }
  replace(uri, range, newText) {
    this.edits.push({ uri: uri.toString(), range, newText });
  }
}

function fakeVscode(settings = {}) {
  const recorded = { diagnostics: new Map(), providers: {}, warnings: [], listeners: {} };
  const on = (name) => (listener) => {
    recorded.listeners[name] = listener;
    return { dispose() {} };
  };
  const vscode = {
    Range,
    Diagnostic,
    DocumentSymbol,
    Location,
    Uri,
    WorkspaceEdit,
    DiagnosticSeverity: { Error: 0, Warning: 1, Information: 2, Hint: 3 },
    workspace: {
      getConfiguration: () => ({ get: (key, fallback) => (key in settings ? settings[key] : fallback) }),
      workspaceFolders: undefined,
      textDocuments: [],
      onDidOpenTextDocument: on("open"),
      onDidChangeTextDocument: on("change"),
      onDidCloseTextDocument: on("close"),
    },
    window: {
      createOutputChannel: () => ({ append() {}, appendLine() {}, dispose() {} }),
      showWarningMessage: (message) => recorded.warnings.push(message),
    },
    languages: {
      createDiagnosticCollection: () => ({
        set: (uri, list) => recorded.diagnostics.set(uri.toString(), list),
        clear: () => recorded.diagnostics.clear(),
        dispose() {},
      }),
      registerDocumentSymbolProvider: (_, provider) => {
        recorded.providers.symbols = provider;
        return { dispose() {} };
      },
      registerDefinitionProvider: (_, provider) => {
        recorded.providers.definition = provider;
        return { dispose() {} };
      },
      registerReferenceProvider: (_, provider) => {
        recorded.providers.references = provider;
        return { dispose() {} };
      },
      registerRenameProvider: (_, provider) => {
        recorded.providers.rename = provider;
        return { dispose() {} };
      },
    },
  };
  return { vscode, recorded };
}

// Every extension a test activates is deactivated afterwards, pass or fail, so a
// failed assertion cannot leave its language server running.
const activated = [];
test.afterEach(async () => {
  for (const extension of activated.splice(0)) await extension.deactivate();
});

/** Load a fresh copy of extension.js with `require("vscode")` answered by the stand-in. */
function loadExtension(vscode) {
  const original = Module._load;
  Module._load = function (request, ...rest) {
    return request === "vscode" ? vscode : original.call(this, request, ...rest);
  };
  try {
    delete require.cache[require.resolve("../extension.js")];
    const extension = require("../extension.js");
    activated.push(extension);
    return extension;
  } finally {
    Module._load = original;
  }
}

function document(uri, text, version = 1) {
  return { uri: Uri.parse(uri), languageId: "blaze", version, getText: () => text };
}

/** Poll until `predicate` holds — the server answers asynchronously, and a fixed
 * sleep would be either slow or flaky on a slow machine. */
async function waitFor(predicate, what, timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs;
  while (!predicate()) {
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
}

// --- convert.js --------------------------------------------------------------

test("protocol values map onto VS Code's types", () => {
  const convert = require("../convert.js");
  const { vscode } = fakeVscode();
  const d = convert.diagnostic(vscode, {
    range: { start: { line: 1, character: 2 }, end: { line: 1, character: 6 } },
    severity: 2,
    message: "m",
  });
  assert.equal(d.severity, vscode.DiagnosticSeverity.Warning);
  assert.deepEqual(d.range.start, { line: 1, character: 2 });
  assert.equal(d.source, "blaze");
  assert.equal(convert.severity(vscode, 1), vscode.DiagnosticSeverity.Error);

  const r = { start: { line: 0, character: 0 }, end: { line: 3, character: 1 } };
  const symbol = convert.documentSymbol(vscode, {
    name: "Box",
    kind: 5, // Class in the protocol
    range: r,
    selectionRange: r,
    children: [{ name: "area", kind: 6, range: r, selectionRange: r, children: [] }],
  });
  // VS Code's SymbolKind.Class is 4 and Method is 5: the protocol's minus one.
  assert.equal(symbol.kind, 4);
  assert.equal(symbol.children[0].kind, 5);
});

// --- extension.js ------------------------------------------------------------

test("the extension wires diagnostics, the outline, and definitions to the editor", async () => {
  const { vscode, recorded } = fakeVscode({ path: BLAZE });
  const extension = loadExtension(vscode);
  const context = { subscriptions: [] };
  const uri = "file:///work/app.bl";
  // Already open when the extension starts.
  vscode.workspace.textDocuments.push(document(uri, "print(1 2)\n"));
  await extension.activate(context);
  assert.deepEqual(recorded.warnings, []);

  await waitFor(() => recorded.diagnostics.has(uri), "diagnostics for the open document");
  const opened = recorded.diagnostics.get(uri);
  assert.equal(opened.length, 1);
  assert.equal(opened[0].severity, vscode.DiagnosticSeverity.Error);

  const text = "LIMIT = 3\ndef twice(n) {\n    return n * LIMIT\n}\nprint(twice(2))\n";
  const doc = document(uri, text, 2);
  recorded.listeners.change({ document: doc });
  await waitFor(() => recorded.diagnostics.get(uri).length === 0, "diagnostics after the fix");

  const symbols = await recorded.providers.symbols.provideDocumentSymbols(doc);
  assert.deepEqual(
    symbols.map((s) => s.name),
    ["LIMIT", "twice"],
  );
  const found = await recorded.providers.definition.provideDefinition(doc, { line: 4, character: 7 });
  assert.equal(found.uri.toString(), uri);
  assert.deepEqual(found.range.start, { line: 1, character: 4 });
  assert.equal(await recorded.providers.definition.provideDefinition(doc, { line: 4, character: 1 }), undefined);

  // Find All References and Rename Symbol, on LIMIT (line 2, in the body).
  const refs = await recorded.providers.references.provideReferences(doc, { line: 2, character: 16 }, {
    includeDeclaration: true,
  });
  assert.deepEqual(
    refs.map((l) => [l.range.start.line, l.range.start.character]),
    [
      [0, 0],
      [2, 15],
    ],
  );
  const where = await recorded.providers.rename.prepareRename(doc, { line: 2, character: 16 });
  assert.deepEqual(where.start, { line: 2, character: 15 });
  const edit = await recorded.providers.rename.provideRenameEdits(doc, { line: 2, character: 16 }, "CAP");
  assert.deepEqual(
    edit.edits.map((e) => [e.uri, e.range.start.line, e.newText]),
    [
      [uri, 0, "CAP"],
      [uri, 2, "CAP"],
    ],
  );
  // Refusals reach the user as errors with the reason.
  await assert.rejects(recorded.providers.rename.prepareRename(doc, { line: 4, character: 1 }), /defined in this file/);
  await assert.rejects(
    recorded.providers.rename.provideRenameEdits(doc, { line: 2, character: 16 }, "twice"),
    /already used/,
  );

  // A document in another language is not sent. The server answers messages
  // in order, so once the outline request after it has come back, anything the
  // text file had caused would already have arrived.
  recorded.listeners.open({ uri: Uri.parse("file:///work/notes.txt"), languageId: "plaintext", getText: () => "" });
  await recorded.providers.symbols.provideDocumentSymbols(doc);
  assert.equal(recorded.diagnostics.has("file:///work/notes.txt"), false);

  // Closing clears the document's squiggles: reopen broken text, then close.
  recorded.listeners.open(document(uri, "print(1 2)\n", 3));
  await waitFor(() => recorded.diagnostics.get(uri).length === 1, "diagnostics after reopening");
  recorded.listeners.close(doc);
  await waitFor(() => recorded.diagnostics.get(uri).length === 0, "diagnostics cleared on close");

  await extension.deactivate();
});

test("a missing executable is a warning, not a crash", async () => {
  const { vscode, recorded } = fakeVscode({ path: "/nonexistent/blaze" });
  const extension = loadExtension(vscode);
  await extension.activate({ subscriptions: [] });
  assert.equal(recorded.warnings.length, 1);
  assert.match(recorded.warnings[0], /blaze\.path/);
  await extension.deactivate();
});

test("the language server can be switched off", async () => {
  const { vscode, recorded } = fakeVscode({ path: BLAZE, "languageServer.enabled": false });
  const extension = loadExtension(vscode);
  await extension.activate({ subscriptions: [] });
  assert.equal(recorded.providers.symbols, undefined);
  await extension.deactivate();
});
