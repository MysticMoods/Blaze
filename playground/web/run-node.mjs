// Run a Blaze script through the playground's .wasm, the way the page will.
// usage: node run-node.mjs <file.wasm> <script.bl>
import { readFileSync } from "node:fs";
import { webcrypto } from "node:crypto";

const [wasmPath, scriptPath] = process.argv.slice(2);
let memory;
const decoder = new TextDecoder();
const imports = {
  env: {
    blaze_write(stream, ptr, len) {
      const text = decoder.decode(new Uint8Array(memory.buffer, ptr, len));
      (stream === 2 ? process.stderr : process.stdout).write(text);
    },
    blaze_random(ptr, len) {
      // getRandomValues takes at most 65536 bytes at a time.
      for (let i = 0; i < len; i += 65536) {
        webcrypto.getRandomValues(new Uint8Array(memory.buffer, ptr + i, Math.min(65536, len - i)));
      }
    },
  },
};
const { instance } = await WebAssembly.instantiate(readFileSync(wasmPath), imports);
memory = instance.exports.memory;
const src = new TextEncoder().encode(readFileSync(scriptPath, "utf8"));
const ptr = instance.exports.blaze_alloc(src.length);
new Uint8Array(memory.buffer, ptr, src.length).set(src);
const status = instance.exports.blaze_run(ptr, src.length);
instance.exports.blaze_free(ptr, src.length);
process.exitCode = status;
