// Side-by-side Codegen Inspector Webview (`Blaze: Inspect Generated Code`).
"use strict";

const path = require("path");
const { getTargetMeta, runBlazeInspect } = require("./targets.js");

function parseStats(targetId, output) {
  const firstLine = (output || "").split("\n")[0] || "";
  const badges = [];
  if (targetId === "native" || targetId === "c") {
    const strict = /strict=(true|false)/.exec(firstLine)?.[1];
    const raws = /raw_refs=(\d+)/.exec(firstLine)?.[1] ?? String((output.match(/\braw_/g) || []).length);
    const arcs = /arc_releases=(\d+)/.exec(firstLine)?.[1]
      ?? String((output.match(/blaze_(?:release|tmp_drain)\(/g) || []).length);
    if (strict) badges.push(`@strict: ${strict}`);
    badges.push(`unboxed raw_*: ${raws}`);
    badges.push(`ARC release/drain: ${arcs}`);
  } else if (targetId === "wasm32") {
    const m = /\((\d+)\s+bytes,\s+(\d+)\s+exports/.exec(firstLine);
    if (m) {
      badges.push(`${m[1]} bytes`);
      badges.push(`${m[2]} export(s)`);
    }
  } else if (targetId === "rp2040") {
    const m = /UF2\s+(\d+)\s+bytes\s+\((\d+)\s+blocks/.exec(firstLine);
    if (m) {
      badges.push(`${m[1]} B UF2`);
      badges.push(`${m[2]} blocks`);
    }
    const crc = /CRC32=(0x[0-9a-fA-F]+)\s+\(valid=(true|false)\)/.exec(output);
    if (crc) badges.push(`boot2 ${crc[1]} (${crc[2] === "true" ? "CRC ok" : "CRC BAD"})`);
  } else {
    const m = /functions=(\d+),\s+main_ops=(\d+)/.exec(firstLine);
    if (m) {
      badges.push(`${m[1]} fn(s)`);
      badges.push(`${m[2]} VM ops`);
    }
  }
  return badges;
}

function inspectorHtml() {
  return `<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<style>
  body {
    margin: 0;
    padding: 0;
    background: var(--vscode-editor-background, #11161d);
    color: var(--vscode-editor-foreground, #e6edf3);
    font-family: var(--vscode-font-family, system-ui, sans-serif);
    display: flex;
    flex-direction: column;
    height: 100vh;
  }
  header {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    padding: 8px 12px;
    border-bottom: 1px solid var(--vscode-panel-border, #2a313c);
    background: var(--vscode-sideBar-background, #161b22);
    font-size: 12px;
  }
  .title { font-weight: 600; margin-right: auto; }
  .pill {
    padding: 2px 8px;
    border-radius: 999px;
    border: 1px solid var(--vscode-badge-background, #30363d);
    background: var(--vscode-badge-background, #21262d);
    color: var(--vscode-badge-foreground, #c9d1d9);
    font-size: 11px;
  }
  button {
    cursor: pointer;
    border: 1px solid var(--vscode-button-border, #3b434d);
    background: var(--vscode-button-secondaryBackground, #21262d);
    color: var(--vscode-button-secondaryForeground, #e6edf3);
    border-radius: 4px;
    padding: 3px 8px;
    font-size: 11px;
  }
  button.active {
    background: var(--vscode-button-background, #238636);
    color: var(--vscode-button-foreground, #fff);
  }
  pre {
    margin: 0;
    padding: 12px;
    overflow: auto;
    flex: 1;
    font-family: var(--vscode-editor-font-family, ui-monospace, monospace);
    font-size: var(--vscode-editor-font-size, 12px);
    line-height: 1.45;
    tab-size: 4;
    white-space: pre;
  }
  .hl-raw { color: #7ee787; font-weight: 600; }
  .hl-arc { color: #ffa657; font-weight: 600; }
  .hl-cmt { color: #8b949e; }
  .hl-err { color: #ff7b72; white-space: pre-wrap; }
</style>
</head>
<body>
  <header>
    <span class="title" id="title">Blaze Codegen Inspector</span>
    <span id="badges"></span>
    <span id="targetButtons"></span>
    <button id="refreshBtn" title="Re-run blaze inspect">Refresh</button>
    <button id="copyBtn" title="Copy generated output">Copy</button>
  </header>
  <pre id="code">Open a .bl file to inspect generated code.</pre>
  <script>
    const vscode = acquireVsCodeApi();
    const titleEl = document.getElementById("title");
    const badgesEl = document.getElementById("badges");
    const targetBtnsEl = document.getElementById("targetButtons");
    const codeEl = document.getElementById("code");
    let rawCode = "";

    const TARGETS = [
      ["vm", "VM"],
      ["native", "Native AOT"],
      ["wasm32", "WASM32"],
      ["rp2040", "RP2040"],
    ];

    function esc(s) {
      return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
    }

    function formatLine(line) {
      const escaped = esc(line);
      if (/^\\s*(\\/\\/|;;)/.test(line)) return '<span class="hl-cmt">' + escaped + '</span>';
      return escaped
        .replace(/\\b(raw_[A-Za-z0-9_]+)\\b/g, '<span class="hl-raw">$1</span>')
        .replace(/\\b(blaze_(?:release|retain|tmp_drain|tmp_push))\\b/g, '<span class="hl-arc">$1</span>');
    }

    document.getElementById("refreshBtn").onclick = () => vscode.postMessage({ type: "refresh" });
    document.getElementById("copyBtn").onclick = () => {
      if (navigator.clipboard && rawCode) navigator.clipboard.writeText(rawCode);
    };

    window.addEventListener("message", (event) => {
      const msg = event.data;
      if (msg.type !== "update") return;
      titleEl.textContent = (msg.fileName || "untitled.bl") + " — " + msg.targetLabel;
      badgesEl.innerHTML = (msg.badges || []).map((b) => '<span class="pill">' + esc(b) + '</span>').join(" ");
      targetBtnsEl.innerHTML = TARGETS.map(([id, label]) =>
        '<button data-target="' + id + '" class="' + (id === msg.targetId ? "active" : "") + '">' + label + '</button>'
      ).join(" ");
      targetBtnsEl.querySelectorAll("button").forEach((btn) => {
        btn.onclick = () => vscode.postMessage({ type: "setTarget", targetId: btn.dataset.target });
      });
      if (msg.ok) {
        rawCode = msg.code || "";
        codeEl.className = "";
        codeEl.innerHTML = rawCode.split("\\n").map(formatLine).join("\\n");
      } else {
        rawCode = msg.error || "Inspection failed";
        codeEl.className = "hl-err";
        codeEl.textContent = rawCode;
      }
    });
  </script>
</body>
</html>`;
}

class CodegenInspector {
  constructor(vscode, options) {
    this.vscode = vscode;
    this.options = options;
    this.panel = null;
    this.timer = null;
    this.lastDoc = null;
    this.requestSeq = 0;
  }

  open(doc, targetId) {
    if (doc) this.lastDoc = doc;
    if (!this.panel) {
      this.panel = this.vscode.window.createWebviewPanel(
        "blazeCodegenInspector",
        "Blaze Codegen Inspector",
        this.vscode.ViewColumn.Beside,
        { enableScripts: true, retainContextWhenHidden: true },
      );
      this.panel.webview.html = inspectorHtml();
      this.panel.webview.onDidReceiveMessage((msg) => {
        if (msg.type === "refresh") {
          this.refreshNow(this.lastDoc || this.activeBlazeDoc(), this.options.getTarget());
        } else if (msg.type === "setTarget" && msg.targetId) {
          this.options.setTarget(msg.targetId);
        }
      });
      this.panel.onDidDispose(() => {
        this.panel = null;
      });
    } else {
      this.panel.reveal(this.vscode.ViewColumn.Beside, true);
    }
    this.refreshNow(this.lastDoc || this.activeBlazeDoc(), targetId || this.options.getTarget());
  }

  activeBlazeDoc() {
    const active = this.vscode.window.activeTextEditor?.document;
    if (active && active.languageId === "blaze") return active;
    return this.lastDoc;
  }

  scheduleUpdate(doc, targetId) {
    if (!this.panel) return;
    if (doc && doc.languageId === "blaze") this.lastDoc = doc;
    clearTimeout(this.timer);
    this.timer = setTimeout(() => {
      this.refreshNow(this.lastDoc || this.activeBlazeDoc(), targetId || this.options.getTarget());
    }, 180);
  }

  async refreshNow(doc, targetId) {
    if (!this.panel) return;
    const meta = getTargetMeta(targetId);
    if (!doc) {
      this.panel.webview.postMessage({
        type: "update",
        targetId: meta.id,
        targetLabel: meta.label,
        fileName: "No active .bl file",
        ok: true,
        badges: [],
        code: "Open or focus a .bl editor to inspect its generated output.",
      });
      return;
    }

    const seq = ++this.requestSeq;
    const filePath = doc.uri.fsPath || doc.uri.path || "untitled.bl";
    const fileName = path.basename(filePath);
    const cwd = this.options.getCwd() || path.dirname(filePath);
    const res = await runBlazeInspect(
      this.options.getExecutable(),
      filePath,
      meta.id,
      doc.getText(),
      cwd,
    );
    if (!this.panel || seq !== this.requestSeq) return;

    if (res.ok) {
      this.panel.title = `Inspect: ${fileName} (${meta.label})`;
      this.panel.webview.postMessage({
        type: "update",
        targetId: meta.id,
        targetLabel: meta.label,
        fileName,
        ok: true,
        badges: parseStats(meta.id, res.stdout),
        code: res.stdout,
      });
    } else {
      this.panel.title = `Inspect: ${fileName} (Error)`;
      this.panel.webview.postMessage({
        type: "update",
        targetId: meta.id,
        targetLabel: meta.label,
        fileName,
        ok: false,
        badges: [],
        error: res.stderr.trim() || res.stdout.trim() || `blaze inspect exited with ${res.code}`,
      });
    }
  }

  dispose() {
    clearTimeout(this.timer);
    if (this.panel) this.panel.dispose();
    this.panel = null;
  }
}

module.exports = { CodegenInspector, parseStats };
