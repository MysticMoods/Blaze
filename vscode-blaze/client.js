// A minimal Language Server Protocol client: JSON-RPC over a child process's
// standard streams.
//
// Deliberately free of dependencies — no `vscode-languageclient`, no npm
// install — and free of the `vscode` module too, so it can be tested with plain
// Node against the real `blaze lsp` (see test/client.test.js). extension.js is
// the thin layer that connects it to the editor.
"use strict";

const { spawn } = require("child_process");

const HEADER_END = Buffer.from("\r\n\r\n");

class LanguageClient {
  /**
   * @param {string} command  the executable to start, e.g. "blaze"
   * @param {string[]} args   its arguments, e.g. ["lsp"]
   * @param {object} hooks    onNotification(method, params), onLog(text),
   *                          onExit(code, signal) — all optional
   * @param {object} options  cwd: the directory to start the server in
   */
  constructor(command, args, hooks = {}, options = {}) {
    this.command = command;
    this.args = args;
    this.hooks = hooks;
    this.options = options;
    this.nextId = 1;
    this.pending = new Map();
    this.buffer = Buffer.alloc(0);
    this.process = null;
    this.exited = false;
  }

  /** Start the server. Resolves once the process is running, rejects if it cannot be started. */
  start() {
    return new Promise((resolve, reject) => {
      const child = spawn(this.command, this.args, { stdio: ["pipe", "pipe", "pipe"], cwd: this.options.cwd });
      this.process = child;
      child.once("error", (error) => {
        this.exited = true;
        this.failPending(error);
        reject(error);
      });
      child.once("spawn", () => resolve());
      child.stdout.on("data", (chunk) => this.receive(chunk));
      child.stderr.on("data", (chunk) => this.log(chunk.toString("utf8")));
      child.once("exit", (code, signal) => {
        this.exited = true;
        this.failPending(new Error(`language server exited (${signal || code})`));
        if (this.hooks.onExit) this.hooks.onExit(code, signal);
      });
    });
  }

  /** Send a request; resolves with its result, rejects with its error. */
  request(method, params, timeoutMs = 10000) {
    if (this.exited) return Promise.reject(new Error("language server is not running"));
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`${method} timed out`));
      }, timeoutMs);
      this.pending.set(id, { resolve, reject, timer });
      this.write({ jsonrpc: "2.0", id, method, params });
    });
  }

  notify(method, params) {
    if (!this.exited) this.write({ jsonrpc: "2.0", method, params });
  }

  /** The protocol's orderly exit: `shutdown`, then `exit` — and a kill if the
   * server has not gone within the timeout, so a stuck server cannot outlive
   * the editor (or a test) that started it. */
  async stop(timeoutMs = 2000) {
    if (this.exited) return;
    try {
      await this.request("shutdown", null, timeoutMs);
    } catch (_) {
      // Answer or not, it is told to exit.
    }
    this.notify("exit", null);
    const gone = await new Promise((resolve) => {
      if (this.exited) return resolve(true);
      const timer = setTimeout(() => resolve(false), timeoutMs);
      this.process.once("exit", () => {
        clearTimeout(timer);
        resolve(true);
      });
    });
    if (!gone) this.kill();
  }

  kill() {
    if (this.process && !this.exited) this.process.kill();
  }

  write(message) {
    const body = Buffer.from(JSON.stringify(message), "utf8");
    // The header counts bytes, not characters.
    this.process.stdin.write(`Content-Length: ${body.length}\r\n\r\n`);
    this.process.stdin.write(body);
  }

  receive(chunk) {
    this.buffer = Buffer.concat([this.buffer, chunk]);
    for (;;) {
      const headerEnd = this.buffer.indexOf(HEADER_END);
      if (headerEnd < 0) return;
      const header = this.buffer.subarray(0, headerEnd).toString("ascii");
      const match = /content-length:\s*(\d+)/i.exec(header);
      if (!match) {
        // Unframed output cannot be recovered from; drop what arrived.
        this.log(`unframed output from the server: ${header}\n`);
        this.buffer = Buffer.alloc(0);
        return;
      }
      const length = Number(match[1]);
      const start = headerEnd + HEADER_END.length;
      if (this.buffer.length < start + length) return; // the rest is on its way
      const body = this.buffer.subarray(start, start + length).toString("utf8");
      this.buffer = this.buffer.subarray(start + length);
      let message;
      try {
        message = JSON.parse(body);
      } catch (error) {
        this.log(`unparseable message from the server: ${error.message}\n`);
        continue;
      }
      this.dispatch(message);
    }
  }

  dispatch(message) {
    if (message.id !== undefined && message.method === undefined) {
      const waiting = this.pending.get(message.id);
      if (!waiting) return;
      this.pending.delete(message.id);
      clearTimeout(waiting.timer);
      if (message.error) {
        const error = new Error(message.error.message);
        error.code = message.error.code;
        waiting.reject(error);
      } else {
        waiting.resolve(message.result === undefined ? null : message.result);
      }
    } else if (message.id !== undefined) {
      // A request from the server. None is supported yet; saying so keeps a
      // server that waits for an answer from hanging.
      this.write({
        jsonrpc: "2.0",
        id: message.id,
        error: { code: -32601, message: `unhandled method ${message.method}` },
      });
    } else if (this.hooks.onNotification) {
      this.hooks.onNotification(message.method, message.params);
    }
  }

  failPending(error) {
    for (const { reject, timer } of this.pending.values()) {
      clearTimeout(timer);
      reject(error);
    }
    this.pending.clear();
  }

  log(text) {
    if (this.hooks.onLog) this.hooks.onLog(text);
  }
}

module.exports = { LanguageClient };
