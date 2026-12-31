// Run a Blaze script through the playground's .wasm, the way the page does.
// usage: node run-node.mjs <file.wasm> <script.bl> [input.txt]
import { readFileSync } from "node:fs";
import { webcrypto } from "node:crypto";

const [wasmPath, scriptPath, inputPath] = process.argv.slice(2);
let memory;
const decoder = new TextDecoder();
const encoder = new TextEncoder();
const sleeper = new Int32Array(new SharedArrayBuffer(4));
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
    blaze_now: () => performance.now() / 1000,
    blaze_epoch: () => Date.now() / 1000,
    blaze_sleep(seconds) {
      Atomics.wait(sleeper, 0, 0, Math.max(0, seconds * 1000));
    },
  },
};
const { instance } = await WebAssembly.instantiate(readFileSync(wasmPath), imports);
memory = instance.exports.memory;
const put = (bytes) => {
  const ptr = instance.exports.blaze_alloc(bytes.length);
  new Uint8Array(memory.buffer, ptr, bytes.length).set(bytes);
  return ptr;
};
const src = encoder.encode(readFileSync(scriptPath, "utf8"));
const input = encoder.encode(inputPath ? readFileSync(inputPath, "utf8") : "");
const srcPtr = put(src);
const inputPtr = put(input);
process.exitCode = instance.exports.blaze_run(srcPtr, src.length, inputPtr, input.length);
