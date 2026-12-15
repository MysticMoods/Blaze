// Target management, RP2040 BOOTSEL detection/flashing, and `blaze inspect` runner.
// Kept free of the `vscode` module so all helpers are directly unit-testable in Node.
"use strict";

const fs = require("fs");
const os = require("os");
const path = require("path");
const { execFile, spawn } = require("child_process");

const TARGETS = [
  {
    id: "vm",
    label: "VM",
    lspTarget: "vm",
    inspectTarget: "vm",
    description: "Bytecode VM (`blaze run`)",
  },
  {
    id: "native",
    label: "Native AOT",
    lspTarget: "native",
    inspectTarget: "native",
    description: "Native AOT C11/C23 (`blaze build --target native`)",
  },
  {
    id: "wasm32",
    label: "WASM32",
    lspTarget: "wasm32",
    inspectTarget: "wasm32",
    description: "WebAssembly + JS Glue (`blaze build --target wasm32`)",
  },
  {
    id: "rp2040",
    label: "RP2040",
    lspTarget: "rp2040",
    inspectTarget: "rp2040",
    description: "Raspberry Pi Pico UF2 (`blaze build --target rp2040`)",
  },
];

function getTargetMeta(id) {
  return TARGETS.find((t) => t.id === id) || TARGETS[0];
}

function nextTarget(currentId) {
  const idx = TARGETS.findIndex((t) => t.id === currentId);
  return TARGETS[(idx + 1) % TARGETS.length];
}

/** Find a mounted Raspberry Pi Pico BOOTSEL drive (contains INFO_UF2.TXT). */
function findBootselMount(extraRoots = []) {
  const user = os.userInfo().username;
  const candidateRoots = [
    ...extraRoots,
    `/media/${user}`,
    `/run/media/${user}`,
    "/media",
    "/mnt",
  ];
  for (const root of candidateRoots) {
    try {
      if (!fs.existsSync(root)) continue;
      // Direct mount check (e.g., passed directly as extraRoots or /mnt/RPI-RP2)
      if (fs.existsSync(path.join(root, "INFO_UF2.TXT"))) {
        return root;
      }
      const directPico = path.join(root, "RPI-RP2");
      if (fs.existsSync(path.join(directPico, "INFO_UF2.TXT"))) {
        return directPico;
      }
      for (const entry of fs.readdirSync(root, { withFileTypes: true })) {
        if (!entry.isDirectory()) continue;
        const full = path.join(root, entry.name);
        if (fs.existsSync(path.join(full, "INFO_UF2.TXT"))) {
          return full;
        }
      }
    } catch (_) {
      // Ignore unreadable mount points.
    }
  }
  return null;
}

function runCommandCapture(command, args, options = {}) {
  return new Promise((resolve) => {
    const child = spawn(command, args, {
      cwd: options.cwd,
      stdio: ["pipe", "pipe", "pipe"],
    });
    let stdout = "";
    let stderr = "";
    let settled = false;
    const finish = (code) => {
      if (settled) return;
      settled = true;
      resolve({ ok: code === 0, code, stdout, stderr });
    };
    child.on("error", (err) => {
      stderr += err.message;
      finish(1);
    });
    child.stdout.on("data", (chunk) => {
      stdout += chunk.toString("utf8");
    });
    child.stderr.on("data", (chunk) => {
      stderr += chunk.toString("utf8");
    });
    child.on("close", (code) => finish(code ?? 1));
    if (options.stdin !== undefined) {
      child.stdin.write(options.stdin);
    }
    child.stdin.end();
  });
}

function runBlazeInspect(executable, filePath, targetId, sourceText, cwd) {
  const meta = getTargetMeta(targetId);
  const args = ["inspect", "--target", meta.inspectTarget];
  if (typeof sourceText === "string") {
    args.push("--stdin", filePath || "untitled.bl");
  } else if (filePath) {
    args.push(filePath);
  }
  return runCommandCapture(executable, args, {
    cwd,
    stdin: typeof sourceText === "string" ? sourceText : undefined,
  });
}

function hasPicotool() {
  return new Promise((resolve) => {
    execFile("picotool", ["version"], (err) => resolve(!err));
  });
}

/** Build a .uf2 for `filePath` and flash to mounted RPI-RP2 (or picotool if on PATH). */
async function flashRp2040(executable, filePath, cwd, onLog = () => {}, extraRoots = []) {
  const stem = path.basename(filePath, path.extname(filePath));
  const outUf2 = path.join(path.dirname(filePath), `${stem}.uf2`);
  onLog(`Building UF2: ${executable} build --target rp2040 -o ${outUf2} ${filePath}`);
  const buildRes = await runCommandCapture(
    executable,
    ["build", "--target", "rp2040", "-o", outUf2, filePath],
    { cwd: cwd || path.dirname(filePath) },
  );
  if (buildRes.stdout.trim()) onLog(buildRes.stdout.trim());
  if (buildRes.stderr.trim()) onLog(buildRes.stderr.trim());
  if (!buildRes.ok || !fs.existsSync(outUf2)) {
    return {
      ok: false,
      uf2Path: outUf2,
      method: "build-failed",
      message: buildRes.stderr.trim() || "RP2040 build failed.",
    };
  }

  const mount = findBootselMount(extraRoots);
  if (mount) {
    const dest = path.join(mount, path.basename(outUf2));
    fs.copyFileSync(outUf2, dest);
    onLog(`Copied ${outUf2} -> ${dest}`);
    return {
      ok: true,
      uf2Path: outUf2,
      dest,
      method: "bootsel-copy",
      message: `Flashed ${path.basename(outUf2)} to ${mount}`,
    };
  }

  if (await hasPicotool()) {
    onLog(`RPI-RP2 mount not found; running picotool load -f -x ${outUf2}`);
    const loadRes = await runCommandCapture("picotool", ["load", "-f", "-x", outUf2], { cwd });
    if (loadRes.stdout.trim()) onLog(loadRes.stdout.trim());
    if (loadRes.stderr.trim()) onLog(loadRes.stderr.trim());
    if (loadRes.ok) {
      return {
        ok: true,
        uf2Path: outUf2,
        method: "picotool",
        message: `Flashed ${path.basename(outUf2)} via picotool`,
      };
    }
    return {
      ok: false,
      uf2Path: outUf2,
      method: "picotool-failed",
      message: loadRes.stderr.trim() || "picotool failed.",
    };
  }

  return {
    ok: false,
    uf2Path: outUf2,
    method: "no-device",
    message: `Built ${outUf2}, but no RPI-RP2 BOOTSEL drive or picotool found. Hold BOOTSEL, plug in Pico, and try again.`,
  };
}

module.exports = {
  TARGETS,
  getTargetMeta,
  nextTarget,
  findBootselMount,
  runCommandCapture,
  runBlazeInspect,
  flashRp2040,
};
