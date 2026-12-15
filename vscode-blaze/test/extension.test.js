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
class CompletionItem {
  constructor(label, kind) {
    Object.assign(this, { label, kind });
  }
}
class MarkdownString {
  constructor(value) {
    this.value = value;
  }
}
class Hover {
  constructor(contents, range) {
    Object.assign(this, { contents, range });
  }
}
const TextEdit = { replace: (range, newText) => ({ range, newText }) };

function fakeVscode(settings = {}) {
  const recorded = {
    diagnostics: new Map(),
    providers: {},
    warnings: [],
    infos: [],
    listeners: {},
    commands: {},
    terminals: [],
    statusItems: [],
    webviews: [],
  };
  const stateMap = new Map();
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
    CompletionItem,
    MarkdownString,
    Hover,
    TextEdit,
    StatusBarAlignment: { Left: 1, Right: 2 },
    ViewColumn: { Active: 1, Beside: 2 },
    CompletionItemKind: {
      Text: 0,
      Method: 1,
      Function: 2,
      Constructor: 3,
      Field: 4,
      Variable: 5,
      Class: 6,
      Interface: 7,
      Module: 8,
      Property: 9,
      Unit: 10,
      Value: 11,
      Enum: 12,
      Keyword: 13,
      Snippet: 14,
      Color: 15,
      File: 16,
      Reference: 17,
      Folder: 18,
      EnumMember: 19,
      Constant: 20,
      Struct: 21,
      Event: 22,
      Operator: 23,
      TypeParameter: 24,
    },
    DiagnosticSeverity: { Error: 0, Warning: 1, Information: 2, Hint: 3 },
    commands: {
      registerCommand: (id, handler) => {
        recorded.commands[id] = handler;
        return { dispose() {} };
      },
    },
    workspace: {
      getConfiguration: () => ({ get: (key, fallback) => (key in settings ? settings[key] : fallback) }),
      workspaceFolders: undefined,
      textDocuments: [],
      onDidOpenTextDocument: on("open"),
      onDidChangeTextDocument: on("change"),
      onDidCloseTextDocument: on("close"),
    },
    window: {
      activeTextEditor: null,
      createOutputChannel: () => ({ append() {}, appendLine() {}, show() {}, dispose() {} }),
      showWarningMessage: (message) => recorded.warnings.push(message),
      showInformationMessage: (message) => recorded.infos.push(message),
      createStatusBarItem: (alignment, priority) => {
        const item = { alignment, priority, text: "", tooltip: "", command: "", shown: false, show() { this.shown = true; }, dispose() {} };
        recorded.statusItems.push(item);
        return item;
      },
      createTerminal: (opts) => {
        const term = { ...opts, sent: [], shown: false, show() { this.shown = true; }, sendText(t) { this.sent.push(t); } };
        recorded.terminals.push(term);
        return term;
      },
      onDidCloseTerminal: on("closeTerminal"),
      onDidChangeActiveTextEditor: on("activeEditor"),
      createWebviewPanel: (viewType, title, column) => {
        const posted = [];
        const panel = {
          viewType,
          title,
          column,
          posted,
          disposed: false,
          webview: {
            html: "",
            onDidReceiveMessage(cb) { panel._onMsg = cb; },
            postMessage(m) { posted.push(m); return Promise.resolve(true); },
          },
          onDidDispose(cb) { panel._onDispose = cb; },
          reveal() {},
          dispose() {
            this.disposed = true;
            if (this._onDispose) this._onDispose();
          },
        };
        recorded.webviews.push(panel);
        return panel;
      },
    },
    env: { openExternal: () => {} },
    workspaceState: {
      get: (k) => stateMap.get(k),
      update: (k, v) => { stateMap.set(k, v); return Promise.resolve(); },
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
      registerHoverProvider: (_, provider) => {
        recorded.providers.hover = provider;
        return { dispose() {} };
      },
      registerCompletionItemProvider: (_, provider) => {
        recorded.providers.completion = provider;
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

  const comp = convert.completionItem(vscode, {
    label: "sqrt",
    kind: 3, // Function in LSP -> 2 in VS Code
    detail: "math.sqrt",
  });
  assert.equal(comp.label, "sqrt");
  assert.equal(comp.kind, 2);
  assert.equal(comp.detail, "math.sqrt");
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

  const hover = await recorded.providers.hover.provideHover(doc, { line: 4, character: 7 });
  assert.ok(hover && hover.contents.value.includes("def twice"), "expected hover info in extension");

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

  // Autocomplete: in scope inside the twice function.
  const completions = await recorded.providers.completion.provideCompletionItems(doc, { line: 2, character: 15 });
  const labels = completions.map((c) => c.label);
  assert(labels.includes("LIMIT"));
  assert(labels.includes("n"));
  assert(labels.includes("print"));
  assert(labels.includes("return"));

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

test("status bar target switcher, codegen inspector, and pure helpers work", async () => {
  const fs = require("fs");
  const os = require("os");
  const path = require("path");
  const { findBootselMount, nextTarget, runBlazeInspect } = require("../targets.js");
  const { buildSttyArgs, resolvePreviewPath } = require("../panels.js");

  assert.equal(nextTarget("vm").id, "native");
  assert.equal(nextTarget("rp2040").id, "vm");

  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), "blaze-pico-test-"));
  const picoDir = path.join(tmpRoot, "RPI-RP2");
  fs.mkdirSync(picoDir);
  fs.writeFileSync(path.join(picoDir, "INFO_UF2.TXT"), "UF2 Bootloader");
  assert.equal(findBootselMount([tmpRoot]), picoDir);
  assert.equal(resolvePreviewPath(tmpRoot), "/");
  fs.writeFileSync(path.join(tmpRoot, "dashboard.html"), "<html></html>");
  assert.equal(resolvePreviewPath(tmpRoot), "/dashboard.html");
  fs.rmSync(tmpRoot, { recursive: true, force: true });

  assert.deepEqual(buildSttyArgs("/dev/ttyACM0", 115200).slice(0, 4), ["-F", "/dev/ttyACM0", "115200", "raw"]);

  const wasmCheck = await runBlazeInspect(
    BLAZE,
    "test.bl",
    "wasm32",
    "# @strict\n@wasm_export\ndef add(a: i32, b: i32) -> i32 { return a + b }\n",
  );
  assert.equal(wasmCheck.ok, true, wasmCheck.stderr);
  assert.match(wasmCheck.stdout, /\(module/);
  assert.match(wasmCheck.stdout, /i32\.add/);

  const { vscode, recorded } = fakeVscode({ path: BLAZE });
  const extension = loadExtension(vscode);
  const uri = "file:///work/switch.bl";
  const doc = document(uri, "import os\ndef f(x) { return [x] }\n", 1);
  doc.uri.fsPath = "/work/switch.bl";
  vscode.workspace.textDocuments.push(doc);
  vscode.window.activeTextEditor = { document: doc };

  await extension.activate({ subscriptions: [], workspaceState: vscode.workspaceState });
  assert.equal(recorded.statusItems[0].text, "$(flame) Blaze: VM");

  await waitFor(() => recorded.diagnostics.has(uri), "initial VM diagnostics");
  assert.deepEqual(recorded.diagnostics.get(uri), []);

  // Switch VM -> Native -> WASM32 -> RP2040
  await recorded.commands["blaze.switchTarget"]();
  assert.equal(recorded.statusItems[0].text, "$(flame) Blaze: Native AOT");
  await recorded.commands["blaze.switchTarget"]();
  assert.equal(recorded.statusItems[0].text, "$(flame) Blaze: WASM32");
  await recorded.commands["blaze.switchTarget"]();
  assert.equal(recorded.statusItems[0].text, "$(flame) Blaze: RP2040");

  await waitFor(() => (recorded.diagnostics.get(uri) || []).length > 0, "RP2040 diagnostics on target switch");

  // Open Codegen Inspector
  recorded.commands["blaze.inspectCode"]();
  assert.equal(recorded.webviews.length, 1);
  await waitFor(() => recorded.webviews[0].posted.some((m) => m.type === "update"), "inspector webview update");
  const update = recorded.webviews[0].posted.findLast((m) => m.type === "update");
  assert.equal(update.targetId, "rp2040");

  await extension.deactivate();
});
