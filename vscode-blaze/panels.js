// Embedded Live Preview (`blaze dev`) and zero-dependency Pico Serial Monitor Webviews.
"use strict";

const fs = require("fs");
const path = require("path");
const { execFileSync, spawn } = require("child_process");

function listSerialPorts(devDir = "/dev") {
  try {
    return fs
      .readdirSync(devDir)
      .filter((name) => /^(ttyACM|ttyUSB)\d+$/.test(name))
      .sort()
      .map((name) => path.join(devDir, name));
  } catch (_) {
    return [];
  }
}

function buildSttyArgs(portPath, baudRate) {
  return ["-F", portPath, String(baudRate), "raw", "-echo", "-echoe", "-echok", "-icanon", "min", "1", "time", "0"];
}

function resolvePreviewPath(projectDir) {
  if (!projectDir) return "/";
  if (fs.existsSync(path.join(projectDir, "index.html"))) return "/";
  if (fs.existsSync(path.join(projectDir, "dashboard.html"))) return "/dashboard.html";
  return "/";
}

function previewHtml(url) {
  return `<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<style>
  body { margin: 0; display: flex; flex-direction: column; height: 100vh;
    background: var(--vscode-editor-background, #11161d);
    color: var(--vscode-editor-foreground, #e6edf3);
    font-family: var(--vscode-font-family, system-ui, sans-serif);
  }
  header {
    display: flex; align-items: center; gap: 6px; padding: 6px 10px;
    background: var(--vscode-sideBar-background, #161b22);
    border-bottom: 1px solid var(--vscode-panel-border, #2a313c);
    font-size: 12px;
  }
  input {
    flex: 1; padding: 4px 8px; border-radius: 4px;
    border: 1px solid var(--vscode-input-border, #30363d);
    background: var(--vscode-input-background, #0d1117);
    color: var(--vscode-input-foreground, #e6edf3);
  }
  button {
    cursor: pointer; padding: 4px 9px; border-radius: 4px;
    border: 1px solid var(--vscode-button-border, #3b434d);
    background: var(--vscode-button-secondaryBackground, #21262d);
    color: var(--vscode-button-secondaryForeground, #e6edf3);
    font-size: 11px;
  }
  button.primary {
    background: var(--vscode-button-background, #238636);
    color: var(--vscode-button-foreground, #fff);
  }
  iframe { flex: 1; width: 100%; border: none; background: #0d1117; }
  pre {
    margin: 0; max-height: 110px; overflow: auto; padding: 6px 10px;
    border-top: 1px solid var(--vscode-panel-border, #2a313c);
    font-family: ui-monospace, monospace; font-size: 11px; color: #8b949e;
  }
</style>
</head>
<body>
  <header>
    <button class="primary" id="startBtn">Start blaze dev</button>
    <button id="stopBtn">Stop</button>
    <button id="reloadBtn">Reload</button>
    <input id="urlInput" value="${url}" />
    <button id="extBtn">Open External</button>
  </header>
  <iframe id="frame" src="${url}"></iframe>
  <pre id="logs">Ready. Click "Start blaze dev" or ensure a server is listening at ${url}.</pre>
  <script>
    const vscode = acquireVsCodeApi();
    const frame = document.getElementById("frame");
    const urlInput = document.getElementById("urlInput");
    const logs = document.getElementById("logs");

    document.getElementById("startBtn").onclick = () => vscode.postMessage({ type: "start" });
    document.getElementById("stopBtn").onclick = () => vscode.postMessage({ type: "stop" });
    document.getElementById("reloadBtn").onclick = () => { frame.src = urlInput.value; };
    document.getElementById("extBtn").onclick = () => vscode.postMessage({ type: "openExternal", url: urlInput.value });
    urlInput.onchange = () => { frame.src = urlInput.value; };

    window.addEventListener("message", (event) => {
      const msg = event.data;
      if (msg.type === "url") {
        urlInput.value = msg.url;
        frame.src = msg.url;
      } else if (msg.type === "log") {
        logs.textContent += "\\n" + msg.text;
        logs.scrollTop = logs.scrollHeight;
      } else if (msg.type === "reload") {
        frame.src = urlInput.value;
      }
    });
  </script>
</body>
</html>`;
}

function serialHtml(ports, defaultPort, defaultBaud) {
  const opts = (ports.length ? ports : [defaultPort])
    .map((p) => `<option value="${p}"${p === defaultPort ? " selected" : ""}>${p}</option>`)
    .join("");
  return `<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<style>
  body { margin: 0; display: flex; flex-direction: column; height: 100vh;
    background: var(--vscode-editor-background, #11161d);
    color: var(--vscode-editor-foreground, #e6edf3);
    font-family: var(--vscode-font-family, system-ui, sans-serif);
  }
  header, footer {
    display: flex; align-items: center; gap: 6px; padding: 6px 10px;
    background: var(--vscode-sideBar-background, #161b22);
    border-bottom: 1px solid var(--vscode-panel-border, #2a313c);
    font-size: 12px;
  }
  footer { border-bottom: none; border-top: 1px solid var(--vscode-panel-border, #2a313c); }
  select, input {
    padding: 4px 6px; border-radius: 4px;
    border: 1px solid var(--vscode-input-border, #30363d);
    background: var(--vscode-input-background, #0d1117);
    color: var(--vscode-input-foreground, #e6edf3);
    font-size: 12px;
  }
  #txInput { flex: 1; }
  button {
    cursor: pointer; padding: 4px 9px; border-radius: 4px;
    border: 1px solid var(--vscode-button-border, #3b434d);
    background: var(--vscode-button-secondaryBackground, #21262d);
    color: var(--vscode-button-secondaryForeground, #e6edf3);
    font-size: 11px;
  }
  button.primary {
    background: var(--vscode-button-background, #238636);
    color: var(--vscode-button-foreground, #fff);
  }
  #status { margin-left: auto; font-size: 11px; color: #8b949e; }
  pre {
    flex: 1; margin: 0; padding: 10px; overflow: auto;
    font-family: var(--vscode-editor-font-family, ui-monospace, monospace);
    font-size: 12px; line-height: 1.4; white-space: pre-wrap; word-break: break-word;
  }
</style>
</head>
<body>
  <header>
    <select id="portSelect">${opts}</select>
    <select id="baudSelect">
      ${[9600, 19200, 38400, 57600, 115200, 230400, 460800, 921600]
        .map((b) => `<option value="${b}"${b === defaultBaud ? " selected" : ""}>${b}</option>`)
        .join("")}
    </select>
    <button class="primary" id="connectBtn">Connect</button>
    <button id="disconnectBtn">Disconnect</button>
    <button id="refreshBtn">Scan Ports</button>
    <button id="clearBtn">Clear</button>
    <span id="status">Disconnected</span>
  </header>
  <pre id="out"></pre>
  <footer>
    <input id="txInput" placeholder="Send UART command + Enter..." />
    <button id="sendBtn">Send</button>
  </footer>
  <script>
    const vscode = acquireVsCodeApi();
    const portSelect = document.getElementById("portSelect");
    const baudSelect = document.getElementById("baudSelect");
    const out = document.getElementById("out");
    const status = document.getElementById("status");
    const txInput = document.getElementById("txInput");

    document.getElementById("connectBtn").onclick = () =>
      vscode.postMessage({ type: "connect", port: portSelect.value, baud: Number(baudSelect.value) });
    document.getElementById("disconnectBtn").onclick = () => vscode.postMessage({ type: "disconnect" });
    document.getElementById("refreshBtn").onclick = () => vscode.postMessage({ type: "scan" });
    document.getElementById("clearBtn").onclick = () => { out.textContent = ""; };

    function sendLine() {
      const text = txInput.value;
      if (!text) return;
      vscode.postMessage({ type: "send", text: text + "\\n" });
      txInput.value = "";
    }
    document.getElementById("sendBtn").onclick = sendLine;
    txInput.onkeydown = (e) => { if (e.key === "Enter") sendLine(); };

    window.addEventListener("message", (event) => {
      const msg = event.data;
      if (msg.type === "ports") {
        const cur = portSelect.value;
        const list = msg.ports.length ? msg.ports : ["${defaultPort}"];
        portSelect.innerHTML = list.map((p) => '<option value="' + p + '">' + p + '</option>').join("");
        if (list.includes(cur)) portSelect.value = cur;
      } else if (msg.type === "status") {
        status.textContent = msg.text;
      } else if (msg.type === "data") {
        out.textContent += msg.text;
        out.scrollTop = out.scrollHeight;
      }
    });
  </script>
</body>
</html>`;
}

class LivePreviewPanel {
  constructor(vscode, options) {
    this.vscode = vscode;
    this.options = options;
    this.panel = null;
    this.devProcess = null;
  }

  open(projectDir, port = 3000) {
    const dir = projectDir || this.options.getCwd();
    const url = `http://127.0.0.1:${port}${resolvePreviewPath(dir)}`;
    if (!this.panel) {
      this.panel = this.vscode.window.createWebviewPanel(
        "blazeLivePreview",
        `Blaze Preview :${port}`,
        this.vscode.ViewColumn.Beside,
        { enableScripts: true, retainContextWhenHidden: true },
      );
      this.panel.webview.html = previewHtml(url);
      this.panel.webview.onDidReceiveMessage((msg) => {
        if (msg.type === "start") {
          this.startDevServer(dir, port);
        } else if (msg.type === "stop") {
          this.stopDevServer();
        } else if (msg.type === "openExternal" && msg.url) {
          this.vscode.env.openExternal(this.vscode.Uri.parse(msg.url));
        }
      });
      this.panel.onDidDispose(() => {
        this.panel = null;
      });
    } else {
      this.panel.reveal(this.vscode.ViewColumn.Beside, true);
      this.panel.webview.postMessage({ type: "url", url });
    }
  }

  startDevServer(projectDir, port = 3000) {
    this.stopDevServer();
    const cwd = projectDir || this.options.getCwd();
    const args = ["dev"];
    if (cwd) args.push(cwd);
    args.push("--port", String(port));
    const child = spawn(this.options.getExecutable(), args, { cwd, stdio: ["ignore", "pipe", "pipe"] });
    this.devProcess = child;
    const sendLog = (chunk) => {
      const text = chunk.toString("utf8").trimEnd();
      if (!text || !this.panel) return;
      this.panel.webview.postMessage({ type: "log", text });
      if (text.includes("listening") || text.includes("Built") || text.includes("Wrote")) {
        setTimeout(() => this.panel?.webview.postMessage({ type: "reload" }), 250);
      }
    };
    child.stdout.on("data", sendLog);
    child.stderr.on("data", sendLog);
    child.on("exit", (code) => {
      if (this.devProcess === child) this.devProcess = null;
      this.panel?.webview.postMessage({ type: "log", text: `[blaze dev exited with ${code}]` });
    });
  }

  stopDevServer() {
    if (this.devProcess) {
      this.devProcess.kill();
      this.devProcess = null;
      this.panel?.webview.postMessage({ type: "log", text: "[blaze dev stopped]" });
    }
  }

  dispose() {
    this.stopDevServer();
    if (this.panel) this.panel.dispose();
    this.panel = null;
  }
}

class SerialMonitorPanel {
  constructor(vscode, options) {
    this.vscode = vscode;
    this.options = options;
    this.panel = null;
    this.readStream = null;
    this.writeStream = null;
  }

  open(defaultPort = "/dev/ttyACM0", defaultBaud = 115200) {
    const ports = listSerialPorts();
    if (!this.panel) {
      this.panel = this.vscode.window.createWebviewPanel(
        "blazeSerialMonitor",
        "Blaze Pico Serial Monitor",
        this.vscode.ViewColumn.Beside,
        { enableScripts: true, retainContextWhenHidden: true },
      );
      this.panel.webview.html = serialHtml(ports, defaultPort, defaultBaud);
      this.panel.webview.onDidReceiveMessage((msg) => {
        if (msg.type === "scan") {
          this.panel?.webview.postMessage({ type: "ports", ports: listSerialPorts() });
        } else if (msg.type === "connect") {
          this.connect(msg.port, msg.baud);
        } else if (msg.type === "disconnect") {
          this.disconnect();
        } else if (msg.type === "send" && this.writeStream) {
          this.writeStream.write(msg.text);
        }
      });
      this.panel.onDidDispose(() => {
        this.disconnect();
        this.panel = null;
      });
    } else {
      this.panel.reveal(this.vscode.ViewColumn.Beside, true);
      this.panel.webview.postMessage({ type: "ports", ports });
    }
  }

  connect(portPath, baudRate) {
    this.disconnect();
    try {
      execFileSync("stty", buildSttyArgs(portPath, baudRate));
    } catch (err) {
      this.panel?.webview.postMessage({ type: "status", text: `stty failed: ${err.message}` });
      return;
    }
    try {
      this.readStream = fs.createReadStream(portPath);
      this.writeStream = fs.createWriteStream(portPath, { flags: "r+" });
      this.readStream.on("data", (chunk) => {
        this.panel?.webview.postMessage({ type: "data", text: chunk.toString("utf8") });
      });
      this.readStream.on("error", (err) => {
        this.panel?.webview.postMessage({ type: "status", text: `Read error: ${err.message}` });
        this.disconnect();
      });
      this.writeStream.on("error", (err) => {
        this.panel?.webview.postMessage({ type: "status", text: `Write error: ${err.message}` });
      });
      this.panel?.webview.postMessage({ type: "status", text: `Connected ${portPath} @ ${baudRate}` });
    } catch (err) {
      this.panel?.webview.postMessage({ type: "status", text: `Open failed: ${err.message}` });
      this.disconnect();
    }
  }

  disconnect() {
    if (this.readStream) {
      this.readStream.destroy();
      this.readStream = null;
    }
    if (this.writeStream) {
      this.writeStream.end();
      this.writeStream = null;
    }
    this.panel?.webview.postMessage({ type: "status", text: "Disconnected" });
  }

  dispose() {
    this.disconnect();
    if (this.panel) this.panel.dispose();
    this.panel = null;
  }
}

module.exports = {
  LivePreviewPanel,
  SerialMonitorPanel,
  listSerialPorts,
  buildSttyArgs,
  resolvePreviewPath,
};
