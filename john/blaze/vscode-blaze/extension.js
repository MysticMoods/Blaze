// Connects VS Code / Antigravity to `blaze lsp` and provides target switching,
// one-click Run / Dev / Pico UF2 flash, side-by-side Codegen Inspector,
// embedded Live Preview, and Pico Serial Monitor.
"use strict";

const path = require("path");
const vscode = require("vscode");
const { LanguageClient } = require("./client.js");
const convert = require("./convert.js");
const { TARGETS, getTargetMeta, nextTarget, flashRp2040 } = require("./targets.js");
const { CodegenInspector } = require("./inspector.js");
const { LivePreviewPanel, SerialMonitorPanel } = require("./panels.js");

const SELECTOR = { language: "blaze" };
const TARGET_STATE_KEY = "blaze.activeTarget";

let client = null;
let inspector = null;
let previewPanel = null;
let serialPanel = null;
const terminals = new Map();

function getOrCreateTerminal(name, cwd) {
  let term = terminals.get(name);
  if (term) return term;
  term = vscode.window.createTerminal({ name, cwd });
  terminals.set(name, term);
  return term;
}

function shellQuote(arg) {
  if (/^[A-Za-z0-9_./:-]+$/.test(arg)) return arg;
  return `"${arg.replace(/(["\\$`])/g, "\\$1")}"`;
}

async function ensureSavedBlazeDoc(editor) {
  const doc = editor?.document || vscode.window.activeTextEditor?.document;
  if (!doc || doc.languageId !== "blaze") {
    vscode.window.showWarningMessage("Open a .bl Blaze file first.");
    return null;
  }
  if (doc.isDirty) {
    await doc.save();
  }
  return doc;
}

async function activate(context) {
  const config = vscode.workspace.getConfiguration("blaze");
  const getExecutable = () => vscode.workspace.getConfiguration("blaze").get("path", "blaze");
  const getCwd = () => vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;

  const output = vscode.window.createOutputChannel("Blaze Language Server");
  const diagnostics = vscode.languages.createDiagnosticCollection("blaze");
  context.subscriptions.push(output, diagnostics);

  let activeTargetId =
    context.workspaceState?.get(TARGET_STATE_KEY) ||
    config.get("defaultTarget", "vm") ||
    "vm";
  if (!TARGETS.some((t) => t.id === activeTargetId)) activeTargetId = "vm";

  const statusItem = vscode.window.createStatusBarItem
    ? vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 100)
    : null;
  if (statusItem) {
    statusItem.command = "blaze.switchTarget";
    context.subscriptions.push(statusItem);
  }

  const updateStatusBar = () => {
    if (!statusItem) return;
    const meta = getTargetMeta(activeTargetId);
    statusItem.text = `$(flame) Blaze: ${meta.label}`;
    statusItem.tooltip = `${meta.description} — click to cycle target`;
    statusItem.show();
  };

  const applyTarget = async (nextId) => {
    const meta = getTargetMeta(nextId);
    activeTargetId = meta.id;
    if (context.workspaceState?.update) {
      await context.workspaceState.update(TARGET_STATE_KEY, meta.id);
    }
    updateStatusBar();
    if (client) {
      client.notify("blaze/setTarget", { target: meta.lspTarget });
    }
    if (inspector?.panel) {
      inspector.refreshNow(inspector.lastDoc || inspector.activeBlazeDoc(), meta.id);
    }
    return meta;
  };

  updateStatusBar();

  inspector = new CodegenInspector(vscode, {
    getExecutable,
    getCwd,
    getTarget: () => activeTargetId,
    setTarget: (id) => applyTarget(id),
  });
  previewPanel = new LivePreviewPanel(vscode, { getExecutable, getCwd });
  serialPanel = new SerialMonitorPanel(vscode, { getCwd });
  context.subscriptions.push(inspector, previewPanel, serialPanel);

  if (vscode.window.onDidCloseTerminal) {
    context.subscriptions.push(
      vscode.window.onDidCloseTerminal((closed) => {
        for (const [k, v] of terminals.entries()) {
          if (v === closed) terminals.delete(k);
        }
      }),
    );
  }

  if (vscode.commands?.registerCommand) {
    context.subscriptions.push(
      vscode.commands.registerCommand("blaze.switchTarget", async () => {
        const next = nextTarget(activeTargetId);
        await applyTarget(next.id);
      }),
      vscode.commands.registerCommand("blaze.runFile", async () => {
        const doc = await ensureSavedBlazeDoc();
        if (!doc) return;
        const filePath = doc.uri.fsPath || doc.uri.path;
        const term = getOrCreateTerminal("Blaze Run", path.dirname(filePath));
        term.show(true);
        term.sendText(`${shellQuote(getExecutable())} run ${shellQuote(filePath)}`);
      }),
      vscode.commands.registerCommand("blaze.devServer", async () => {
        const doc = vscode.window.activeTextEditor?.document;
        const dir =
          (doc && doc.languageId === "blaze" && doc.uri.fsPath ? path.dirname(doc.uri.fsPath) : null) ||
          getCwd() ||
          ".";
        const port = vscode.workspace.getConfiguration("blaze").get("dev.port", 3000);
        const term = getOrCreateTerminal("Blaze Dev", dir);
        term.show(true);
        term.sendText(`${shellQuote(getExecutable())} dev ${shellQuote(dir)} --port ${port}`);
      }),
      vscode.commands.registerCommand("blaze.flashPico", async () => {
        const doc = await ensureSavedBlazeDoc();
        if (!doc) return;
        const filePath = doc.uri.fsPath || doc.uri.path;
        const cwd = getCwd() || path.dirname(filePath);
        output.show(true);
        const result = await flashRp2040(
          getExecutable(),
          filePath,
          cwd,
          (line) => output.appendLine(`[flash] ${line}`),
        );
        if (result.ok) {
          vscode.window.showInformationMessage(`Blaze: ${result.message}`);
        } else {
          vscode.window.showWarningMessage(`Blaze: ${result.message}`);
        }
      }),
      vscode.commands.registerCommand("blaze.inspectCode", () => {
        const doc = vscode.window.activeTextEditor?.document;
        inspector.open(doc && doc.languageId === "blaze" ? doc : null, activeTargetId);
      }),
      vscode.commands.registerCommand("blaze.livePreview", () => {
        const doc = vscode.window.activeTextEditor?.document;
        const dir =
          (doc && doc.languageId === "blaze" && doc.uri.fsPath ? path.dirname(doc.uri.fsPath) : null) ||
          getCwd();
        const port = vscode.workspace.getConfiguration("blaze").get("dev.port", 3000);
        previewPanel.open(dir, port);
      }),
      vscode.commands.registerCommand("blaze.serialMonitor", () => {
        const cfg = vscode.workspace.getConfiguration("blaze");
        const port = cfg.get("serial.port", "/dev/ttyACM0");
        const baud = cfg.get("serial.baudRate", 115200);
        serialPanel.open(port, baud);
      }),
    );
  }

  if (vscode.window.onDidChangeActiveTextEditor) {
    context.subscriptions.push(
      vscode.window.onDidChangeActiveTextEditor((editor) => {
        if (editor?.document?.languageId === "blaze") {
          inspector.scheduleUpdate(editor.document, activeTargetId);
        }
      }),
    );
  }

  if (!config.get("languageServer.enabled", true)) return;

  const executable = getExecutable();
  const cwd = getCwd();
  client = new LanguageClient(executable, ["lsp"], {
    onLog: (text) => output.append(text),
    onNotification(method, params) {
      if (method === "textDocument/publishDiagnostics") {
        diagnostics.set(
          vscode.Uri.parse(params.uri),
          params.diagnostics.map((d) => convert.diagnostic(vscode, d)),
        );
      }
    },
    onExit(code) {
      output.appendLine(`[extension] language server exited with ${code}`);
      diagnostics.clear();
    },
  }, { cwd });

  try {
    await client.start();
    await client.request("initialize", {
      processId: process.pid,
      rootUri: vscode.workspace.workspaceFolders?.[0]?.uri.toString() ?? null,
      capabilities: {},
    });
    client.notify("initialized", {});
    if (activeTargetId !== "vm") {
      client.notify("blaze/setTarget", { target: getTargetMeta(activeTargetId).lspTarget });
    }
  } catch (error) {
    client = null;
    vscode.window.showWarningMessage(
      `Blaze: could not start the language server with "${executable} lsp" (${error.message}). ` +
        'Set "blaze.path" to the blaze executable.',
    );
    return;
  }

  // Full-text sync, which is what the server asks for.
  const isBlaze = (doc) => doc.languageId === "blaze";
  const open = (doc) => {
    if (!isBlaze(doc)) return;
    client.notify("textDocument/didOpen", {
      textDocument: { uri: doc.uri.toString(), languageId: "blaze", version: doc.version, text: doc.getText() },
    });
  };
  vscode.workspace.textDocuments.forEach(open);
  context.subscriptions.push(
    vscode.workspace.onDidOpenTextDocument(open),
    vscode.workspace.onDidChangeTextDocument((event) => {
      if (!isBlaze(event.document)) return;
      client.notify("textDocument/didChange", {
        textDocument: { uri: event.document.uri.toString(), version: event.document.version },
        contentChanges: [{ text: event.document.getText() }],
      });
      inspector.scheduleUpdate(event.document, activeTargetId);
    }),
    vscode.workspace.onDidCloseTextDocument((doc) => {
      if (!isBlaze(doc)) return;
      client.notify("textDocument/didClose", { textDocument: { uri: doc.uri.toString() } });
    }),
  );

  context.subscriptions.push(
    vscode.languages.registerDocumentSymbolProvider(SELECTOR, {
      async provideDocumentSymbols(doc) {
        const symbols = await ask("textDocument/documentSymbol", { textDocument: { uri: doc.uri.toString() } });
        return (symbols || []).map((s) => convert.documentSymbol(vscode, s));
      },
    }),
    vscode.languages.registerDefinitionProvider(SELECTOR, {
      async provideDefinition(doc, position) {
        const found = await ask("textDocument/definition", {
          textDocument: { uri: doc.uri.toString() },
          position: { line: position.line, character: position.character },
        });
        return found ? convert.location(vscode, found) : undefined;
      },
    }),
    vscode.languages.registerReferenceProvider(SELECTOR, {
      async provideReferences(doc, position, ctx) {
        const found = await ask("textDocument/references", {
          textDocument: { uri: doc.uri.toString() },
          position: { line: position.line, character: position.character },
          context: { includeDeclaration: ctx.includeDeclaration },
        });
        return (found || []).map((l) => convert.location(vscode, l));
      },
    }),
    vscode.languages.registerRenameProvider(SELECTOR, {
      async prepareRename(doc, position) {
        const found = await ask("textDocument/prepareRename", {
          textDocument: { uri: doc.uri.toString() },
          position: { line: position.line, character: position.character },
        });
        if (!found) throw new Error("Only a name defined in this file can be renamed.");
        return convert.range(vscode, found);
      },
      async provideRenameEdits(doc, position, newName) {
        const edit = await client.request("textDocument/rename", {
          textDocument: { uri: doc.uri.toString() },
          position: { line: position.line, character: position.character },
          newName,
        });
        return convert.workspaceEdit(vscode, edit);
      },
    }),
    vscode.languages.registerHoverProvider(SELECTOR, {
      async provideHover(doc, position) {
        const found = await ask("textDocument/hover", {
          textDocument: { uri: doc.uri.toString() },
          position: { line: position.line, character: position.character },
        });
        return found ? convert.hover(vscode, found) : undefined;
      },
    }),
    vscode.languages.registerCompletionItemProvider(
      SELECTOR,
      {
        async provideCompletionItems(doc, position) {
          const items = await ask("textDocument/completion", {
            textDocument: { uri: doc.uri.toString() },
            position: { line: position.line, character: position.character },
          });
          return (items || []).map((item) => convert.completionItem(vscode, item));
        },
      },
      ".",
    ),
  );
}

/** A request whose failure becomes "no answer" rather than an error popup. */
async function ask(method, params) {
  if (!client) return null;
  try {
    return await client.request(method, params);
  } catch (_) {
    return null;
  }
}

async function deactivate() {
  if (inspector) inspector.dispose();
  inspector = null;
  if (previewPanel) previewPanel.dispose();
  previewPanel = null;
  if (serialPanel) serialPanel.dispose();
  serialPanel = null;
  terminals.clear();
  if (client) await client.stop();
  client = null;
}

module.exports = { activate, deactivate };
