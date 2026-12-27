//! Thin JavaScript / Browser glue generator for Blaze `wasm32` modules.
//!
//! Generates `<out>.wasm.js` providing:
//! - UTF-8 linear memory string marshaling (`readStr`, `writeStr` via `blaze_alloc`)
//! - `web` import bindings (DOM text/value/html/classes/attrs/append, events, fetch, WebSocket, Canvas 2D, console)
//! - Clean typed JS wrapper functions for every `@wasm_export` function

use crate::ast::BlazeType;
use crate::wasm::WasmArtifact;

/// Generate ES-compatible / UMD-friendly JavaScript glue for instantiating a
/// compiled Blaze `.wasm` module in either a Browser or Node.js.
pub fn generate_js_glue(wasm_filename: &str, artifact: &WasmArtifact) -> String {
    let mut exports_wrappers = String::new();
    for exp in &artifact.exports {
        let js_params: Vec<String> = exp.params.iter().map(|(n, _)| sanitize_js(n)).collect();
        let mut arg_prep = Vec::new();
        for (n, ty) in &exp.params {
            let jn = sanitize_js(n);
            if matches!(ty, BlazeType::Str) {
                arg_prep.push(format!("writeStr({jn})"));
            } else if matches!(ty, BlazeType::Int | BlazeType::I64 | BlazeType::U64) {
                // An i64 parameter takes a BigInt; accept a plain number too.
                arg_prep.push(format!("BigInt({jn})"));
            } else {
                arg_prep.push(jn);
            }
        }
        let call = format!("instance.exports[\"{}\"]({})", exp.name, arg_prep.join(", "));
        let wrapped = if matches!(exp.return_type, BlazeType::Str) {
            format!("readStr({call})")
        } else if matches!(exp.return_type, BlazeType::Bool) {
            format!("Boolean({call})")
        } else if matches!(exp.return_type, BlazeType::Int) {
            // A plain int comes back as a number when that is exact.
            format!("jsInt({call})")
        } else {
            call
        };
        let fn_name = sanitize_js(&exp.name);
        exports_wrappers.push_str(&format!(
            "    {fn_name}({}) {{ try {{ return {wrapped}; }} catch (e) {{ rethrow(e); }} }},\n",
            js_params.join(", ")
        ));
    }

    let error_slot = artifact.error_slot.unwrap_or(0);
    format!(
        r#"// Auto-generated Blaze wasm32 JS runtime glue for {wasm_filename}
export async function loadBlazeWasm(wasmInput, hostOverrides = {{}}) {{
  let bytes;
  if (wasmInput instanceof ArrayBuffer || ArrayBuffer.isView(wasmInput)) {{
    bytes = wasmInput;
  }} else if (typeof fetch === "function" && typeof window !== "undefined") {{
    const url = wasmInput || "./{wasm_filename}";
    const res = await fetch(url);
    bytes = await res.arrayBuffer();
  }} else {{
    const fs = await import("node:fs");
    const path = await import("node:path");
    const target = wasmInput || path.resolve(path.dirname(new URL(import.meta.url).pathname), "{wasm_filename}");
    bytes = fs.readFileSync(target);
  }}

  let instance = null;
  const encoder = new TextEncoder();
  const decoder = new TextDecoder("utf-8");

  function memU8() {{
    return new Uint8Array(instance.exports.memory.buffer);
  }}

  function readStr(ptr) {{
    if (!ptr) return "";
    const u8 = memU8();
    let end = ptr;
    while (end < u8.length && u8[end] !== 0) end++;
    return decoder.decode(u8.subarray(ptr, end));
  }}

  function jsInt(v) {{
    return v >= -9007199254740991n && v <= 9007199254740991n ? Number(v) : v;
  }}

  // A raise stores its message's address at ERROR_SLOT and traps; turn the
  // trap back into an Error carrying that message.
  const ERROR_SLOT = {error_slot};
  function rethrow(e) {{
    if (ERROR_SLOT) {{
      const view = new DataView(instance.exports.memory.buffer);
      const p = view.getUint32(ERROR_SLOT, true);
      if (p) {{
        view.setUint32(ERROR_SLOT, 0, true);
        line = "";
        throw new Error(readStr(p));
      }}
    }}
    throw e;
  }}

  function writeStr(text) {{
    const raw = encoder.encode(String(text ?? ""));
    const ptr = instance.exports.blaze_alloc(raw.length + 1);
    const u8 = memU8();
    u8.set(raw, ptr);
    u8[ptr + raw.length] = 0;
    return ptr;
  }}

  const sockets = [];
  const doc = hostOverrides.document || (typeof document !== "undefined" ? document : null);
  const fetcher = hostOverrides.fetch || (typeof fetch === "function" ? fetch.bind(globalThis) : null);
  const logger = hostOverrides.log || ((msg) => console.log(msg));

  function qs(selPtr) {{
    if (!doc) return null;
    return doc.querySelector(readStr(selPtr));
  }}

  function ctx2d(selPtr) {{
    const el = qs(selPtr);
    return el && typeof el.getContext === "function" ? el.getContext("2d") : null;
  }}

  // Python's repr of a float: the shortest digits that read back as the same
  // double (JS and CPython agree on those), laid out by CPython's rules --
  // exponent form outside 1e-4 <= |x| < 1e16, and always a decimal point.
  function pyFloat(x) {{
    if (Number.isNaN(x)) return "nan";
    if (x === Infinity) return "inf";
    if (x === -Infinity) return "-inf";
    if (x === 0) return Object.is(x, -0) ? "-0.0" : "0.0";
    let [mant, exp] = x.toExponential().split("e");
    const n = parseInt(exp, 10);
    const neg = mant[0] === "-";
    if (neg) mant = mant.slice(1);
    const d = mant.replace(".", "");
    let s;
    if (n < -4 || n >= 16) {{
      s = d[0] + (d.length > 1 ? "." + d.slice(1) : "") + "e" + (n < 0 ? "-" : "+") +
        String(Math.abs(n)).padStart(2, "0");
    }} else if (n < 0) {{
      s = "0." + "0".repeat(-n - 1) + d;
    }} else if (d.length <= n + 1) {{
      s = d + "0".repeat(n + 1 - d.length) + ".0";
    }} else {{
      s = d.slice(0, n + 1) + "." + d.slice(n + 1);
    }}
    return neg ? "-" + s : s;
  }}

  // `print` writes its pieces here and `print_end` emits the line.
  let line = "";

  const web = {{
    log(msgPtr) {{ logger(readStr(msgPtr)); }},
    log_int(val) {{ logger(val); }},
    print_str(p) {{ line += readStr(p); }},
    print_i32(v) {{ line += String(v); }},
    print_u32(v) {{ line += String(v >>> 0); }},
    print_i64(v) {{ line += String(v); }},
    print_u64(v) {{ line += String(BigInt.asUintN(64, v)); }},
    print_f64(v) {{ line += pyFloat(v); }},
    print_bool(v) {{ line += v ? "true" : "false"; }},
    print_nil() {{ line += "nil"; }},
    print_sep() {{ line += " "; }},
    print_end() {{ const s = line; line = ""; logger(s); }},
    dom_set_text(selPtr, txtPtr) {{
      const el = qs(selPtr);
      if (el) el.textContent = readStr(txtPtr);
    }},
    dom_get_text(selPtr) {{
      const el = qs(selPtr);
      return writeStr(el ? (el.textContent ?? "") : "");
    }},
    dom_get_value(selPtr) {{
      const el = qs(selPtr);
      return writeStr(el ? (el.value ?? "") : "");
    }},
    dom_set_value(selPtr, valPtr) {{
      const el = qs(selPtr);
      if (el) el.value = readStr(valPtr);
    }},
    dom_set_html(selPtr, htmlPtr) {{
      const el = qs(selPtr);
      if (el) el.innerHTML = readStr(htmlPtr);
    }},
    dom_add_class(selPtr, clsPtr) {{
      const el = qs(selPtr);
      if (el?.classList) el.classList.add(readStr(clsPtr));
    }},
    dom_remove_class(selPtr, clsPtr) {{
      const el = qs(selPtr);
      if (el?.classList) el.classList.remove(readStr(clsPtr));
    }},
    dom_set_attr(selPtr, keyPtr, valPtr) {{
      const el = qs(selPtr);
      if (el?.setAttribute) el.setAttribute(readStr(keyPtr), readStr(valPtr));
    }},
    dom_append(selPtr, htmlPtr) {{
      const el = qs(selPtr);
      if (el?.insertAdjacentHTML) el.insertAdjacentHTML("beforeend", readStr(htmlPtr));
      else if (el) el.innerHTML = (el.innerHTML || "") + readStr(htmlPtr);
    }},
    on_event(selPtr, evtPtr, cbPtr) {{
      const el = qs(selPtr);
      const evt = readStr(evtPtr);
      const cbName = readStr(cbPtr);
      if (el?.addEventListener) {{
        el.addEventListener(evt, () => {{
          const fn = instance.exports[cbName];
          if (typeof fn === "function") fn();
        }});
      }}
    }},
    fetch_get(urlPtr, cbPtr) {{
      if (!fetcher) return;
      const url = readStr(urlPtr);
      const cbName = readStr(cbPtr);
      fetcher(url).then((r) => r.text()).then((body) => {{
        const fn = instance.exports[cbName];
        if (typeof fn === "function") fn(writeStr(body));
      }}).catch((err) => logger(`[blaze web.fetch_get] ${{err}}`));
    }},
    fetch_post(urlPtr, bodyPtr, cbPtr) {{
      if (!fetcher) return;
      const url = readStr(urlPtr);
      const body = readStr(bodyPtr);
      const cbName = readStr(cbPtr);
      fetcher(url, {{
        method: "POST",
        headers: {{ "Content-Type": "application/json" }},
        body,
      }}).then((r) => r.text()).then((resText) => {{
        const fn = instance.exports[cbName];
        if (typeof fn === "function") fn(writeStr(resText));
      }}).catch((err) => logger(`[blaze web.fetch_post] ${{err}}`));
    }},
    ws_connect(urlPtr, cbPtr) {{
      const WS = hostOverrides.WebSocket || (typeof WebSocket !== "undefined" ? WebSocket : null);
      if (!WS) return -1;
      const ws = new WS(readStr(urlPtr));
      const cbName = readStr(cbPtr);
      const id = sockets.length;
      sockets.push(ws);
      ws.onmessage = (ev) => {{
        const fn = instance.exports[cbName];
        if (typeof fn === "function") fn(writeStr(String(ev.data ?? "")));
      }};
      return id;
    }},
    ws_send(handle, dataPtr) {{
      const ws = sockets[handle];
      if (ws && ws.readyState === 1) ws.send(readStr(dataPtr));
    }},
    ws_connect_bin(urlPtr, cbPtr) {{
      const WS = hostOverrides.WebSocket || (typeof WebSocket !== "undefined" ? WebSocket : null);
      if (!WS) return -1;
      const ws = new WS(readStr(urlPtr));
      ws.binaryType = "arraybuffer";
      const cbName = readStr(cbPtr);
      const id = sockets.length;
      sockets.push(ws);
      ws.onmessage = async (ev) => {{
        const fn = instance.exports[cbName];
        if (typeof fn !== "function") return;
        let raw;
        if (ev.data instanceof ArrayBuffer) {{
          raw = new Uint8Array(ev.data);
        }} else if (ArrayBuffer.isView(ev.data)) {{
          raw = new Uint8Array(ev.data.buffer, ev.data.byteOffset, ev.data.byteLength);
        }} else if (ev.data && typeof ev.data.arrayBuffer === "function") {{
          raw = new Uint8Array(await ev.data.arrayBuffer());
        }} else {{
          raw = encoder.encode(String(ev.data ?? ""));
        }}
        const markFn = instance.exports.blaze_heap_mark;
        const restFn = instance.exports.blaze_heap_restore;
        const mark = typeof markFn === "function" ? markFn() : null;
        const ptr = instance.exports.blaze_alloc(raw.length);
        memU8().set(raw, ptr);
        try {{
          fn(ptr, raw.length);
        }} finally {{
          if (mark !== null && typeof restFn === "function") restFn(mark);
        }}
      }};
      return id;
    }},
    ws_send_bytes(handle, ptr, len) {{
      const ws = sockets[handle];
      if (ws && ws.readyState === 1) {{
        const slice = memU8().slice(ptr, ptr + len);
        ws.send(slice);
      }}
    }},
    canvas_clear(selPtr, colorPtr) {{
      const el = qs(selPtr);
      const c = ctx2d(selPtr);
      if (el && c) {{
        c.fillStyle = readStr(colorPtr);
        c.fillRect(0, 0, el.width || 300, el.height || 150);
      }}
    }},
    canvas_fill_rect(selPtr, x, y, w, h, colorPtr) {{
      const c = ctx2d(selPtr);
      if (c) {{
        c.fillStyle = readStr(colorPtr);
        c.fillRect(x, y, w, h);
      }}
    }},
    canvas_fill_circle(selPtr, cx, cy, r, colorPtr) {{
      const c = ctx2d(selPtr);
      if (c && typeof c.beginPath === "function") {{
        c.fillStyle = readStr(colorPtr);
        c.beginPath();
        c.arc(cx, cy, r, 0, Math.PI * 2);
        c.fill();
      }}
    }},
    canvas_draw_text(selPtr, textPtr, x, y, colorPtr) {{
      const c = ctx2d(selPtr);
      if (c) {{
        c.fillStyle = readStr(colorPtr);
        if (typeof c.fillText === "function") c.fillText(readStr(textPtr), x, y);
      }}
    }},
    canvas_begin_path(selPtr) {{
      const c = ctx2d(selPtr);
      if (c && typeof c.beginPath === "function") c.beginPath();
    }},
    canvas_move_to(selPtr, x, y) {{
      const c = ctx2d(selPtr);
      if (c && typeof c.moveTo === "function") c.moveTo(x, y);
    }},
    canvas_line_to(selPtr, x, y) {{
      const c = ctx2d(selPtr);
      if (c && typeof c.lineTo === "function") c.lineTo(x, y);
    }},
    canvas_stroke(selPtr, colorPtr, width) {{
      const c = ctx2d(selPtr);
      if (c && typeof c.stroke === "function") {{
        c.strokeStyle = readStr(colorPtr);
        c.lineWidth = width;
        c.stroke();
      }}
    }},
    request_animation_frame(cbPtr) {{
      const cbName = readStr(cbPtr);
      const sched = hostOverrides.requestAnimationFrame
        || (typeof requestAnimationFrame === "function" ? requestAnimationFrame : (f) => setTimeout(f, 16));
      sched(() => {{
        const fn = instance.exports[cbName];
        if (typeof fn !== "function") return;
        const markFn = instance.exports.blaze_heap_mark;
        const restFn = instance.exports.blaze_heap_restore;
        const mark = typeof markFn === "function" ? markFn() : null;
        try {{
          fn();
        }} finally {{
          if (mark !== null && typeof restFn === "function") restFn(mark);
        }}
      }});
    }},
    ...hostOverrides.web,
  }};

  const imports = {{
    web,
    env: hostOverrides.env || {{}},
    ...hostOverrides.imports,
  }};

  const result = await WebAssembly.instantiate(bytes, imports);
  instance = result.instance;

  return {{
    instance,
    exports: instance.exports,
    readStr,
    writeStr,
{exports_wrappers}  }};
}}
"#
    )
}

fn sanitize_js(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '$' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "_fn".to_string()
    } else {
        out
    }
}
