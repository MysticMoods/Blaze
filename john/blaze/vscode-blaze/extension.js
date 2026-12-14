// Connects VS Code to the Blaze language server, `blaze lsp`.
//
// Diagnostics as you type, the outline (Outline view, breadcrumbs, Go to
// Symbol), Go to Definition, Find All References, Rename Symbol, and
// Autocomplete. The protocol work is in client.js and the
// type mapping in convert.js; this file is only the wiring, so it is kept
// small — it is the one part that cannot be tested outside the editor.
"use strict";

const vscode = require("vscode");
const { LanguageClient } = require("./client.js");
const convert = require("./convert.js");

const SELECTOR = { language: "blaze" };

let client = null;

async function activate(context) {
  const config = vscode.workspace.getConfiguration("blaze");
  if (!config.get("languageServer.enabled", true)) return;

  const output = vscode.window.createOutputChannel("Blaze Language Server");
  const diagnostics = vscode.languages.createDiagnosticCollection("blaze");
  context.subscriptions.push(output, diagnostics);

  const executable = config.get("path", "blaze");
  // Started in the workspace folder, so an import that falls back to the
  // working directory resolves as `blaze run` from the project root would.
  const cwd = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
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
      async provideReferences(doc, position, context) {
        const found = await ask("textDocument/references", {
          textDocument: { uri: doc.uri.toString() },
          position: { line: position.line, character: position.character },
          context: { includeDeclaration: context.includeDeclaration },
        });
        return (found || []).map((l) => convert.location(vscode, l));
      },
    }),
    vscode.languages.registerRenameProvider(SELECTOR, {
      // Asked first, so rename is not offered on a builtin or an attribute.
      async prepareRename(doc, position) {
        const found = await ask("textDocument/prepareRename", {
          textDocument: { uri: doc.uri.toString() },
          position: { line: position.line, character: position.character },
        });
        if (!found) throw new Error("Only a name defined in this file can be renamed.");
        return convert.range(vscode, found);
      },
      // Not through `ask`: a refused rename's reason is the message to show.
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
      "."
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
  if (client) await client.stop();
  client = null;
}

module.exports = { activate, deactivate };
