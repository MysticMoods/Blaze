// Protocol values to VS Code's types. Takes the `vscode` module as a parameter
// rather than requiring it, so test/convert.test.js can check the mapping with
// a stand-in outside the editor.
"use strict";

function range(vscode, r) {
  return new vscode.Range(r.start.line, r.start.character, r.end.line, r.end.character);
}

// The protocol numbers severities from 1 (Error); VS Code from 0.
function severity(vscode, level) {
  switch (level) {
    case 1:
      return vscode.DiagnosticSeverity.Error;
    case 2:
      return vscode.DiagnosticSeverity.Warning;
    case 3:
      return vscode.DiagnosticSeverity.Information;
    default:
      return vscode.DiagnosticSeverity.Hint;
  }
}

function diagnostic(vscode, d) {
  const out = new vscode.Diagnostic(range(vscode, d.range), d.message, severity(vscode, d.severity));
  out.source = d.source || "blaze";
  return out;
}

// The protocol's SymbolKind is VS Code's plus one: both enumerate the same
// kinds in the same order, the protocol starting at File = 1.
function documentSymbol(vscode, s) {
  const out = new vscode.DocumentSymbol(
    s.name,
    "",
    s.kind - 1,
    range(vscode, s.range),
    range(vscode, s.selectionRange),
  );
  out.children = (s.children || []).map((child) => documentSymbol(vscode, child));
  return out;
}

function location(vscode, l) {
  return new vscode.Location(vscode.Uri.parse(l.uri), range(vscode, l.range));
}

// A WorkspaceEdit's `changes`: uri -> the text edits to make there.
function workspaceEdit(vscode, edit) {
  const out = new vscode.WorkspaceEdit();
  for (const [uri, edits] of Object.entries(edit.changes || {})) {
    for (const e of edits) out.replace(vscode.Uri.parse(uri), range(vscode, e.range), e.newText);
  }
  return out;
}

// A CompletionItem from the protocol.
function completionItem(vscode, item) {
  const kind = item.kind ? item.kind - 1 : (vscode.CompletionItemKind ? vscode.CompletionItemKind.Variable : 5);
  const out = new vscode.CompletionItem(item.label, kind);
  if (item.detail) out.detail = item.detail;
  if (Array.isArray(item.additionalTextEdits) && vscode.TextEdit) {
    out.additionalTextEdits = item.additionalTextEdits.map((e) =>
      vscode.TextEdit.replace(range(vscode, e.range), e.newText),
    );
  }
  return out;
}

function hover(vscode, h) {
  if (!h || !h.contents) return undefined;
  const text = typeof h.contents === "string" ? h.contents : h.contents.value || "";
  const md = vscode.MarkdownString ? new vscode.MarkdownString(text) : text;
  const r = h.range ? range(vscode, h.range) : undefined;
  return new vscode.Hover(md, r);
}

module.exports = { range, severity, diagnostic, documentSymbol, location, workspaceEdit, completionItem, hover };
