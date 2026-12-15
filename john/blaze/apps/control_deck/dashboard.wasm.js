// Auto-generated Blaze wasm32 JS runtime glue for dashboard.wasm
export async function loadBlazeWasm(wasmInput, hostOverrides = {}) {
  let bytes;
  if (wasmInput instanceof ArrayBuffer || ArrayBuffer.isView(wasmInput)) {
    bytes = wasmInput;
  } else if (typeof fetch === "function" && typeof window !== "undefined") {
    const url = wasmInput || "./dashboard.wasm";
    const res = await fetch(url);
    bytes = await res.arrayBuffer();
  } else {
    const fs = await import("node:fs");
    const path = await import("node:path");
    const target = wasmInput || path.resolve(path.dirname(new URL(import.meta.url).pathname), "dashboard.wasm");
    bytes = fs.readFileSync(target);
  }

  let instance = null;
  const encoder = new TextEncoder();
  const decoder = new TextDecoder("utf-8");

  function memU8() {
    return new Uint8Array(instance.exports.memory.buffer);
  }

  function readStr(ptr) {
    if (!ptr) return "";
    const u8 = memU8();
    let end = ptr;
    while (end < u8.length && u8[end] !== 0) end++;
    return decoder.decode(u8.subarray(ptr, end));
  }

  function writeStr(text) {
    const raw = encoder.encode(String(text ?? ""));
    const ptr = instance.exports.blaze_alloc(raw.length + 1);
    const u8 = memU8();
    u8.set(raw, ptr);
    u8[ptr + raw.length] = 0;
    return ptr;
  }

  const sockets = [];
  const doc = hostOverrides.document || (typeof document !== "undefined" ? document : null);
  const fetcher = hostOverrides.fetch || (typeof fetch === "function" ? fetch.bind(globalThis) : null);
  const logger = hostOverrides.log || ((msg) => console.log(msg));

  function qs(selPtr) {
    if (!doc) return null;
    return doc.querySelector(readStr(selPtr));
  }

  function ctx2d(selPtr) {
    const el = qs(selPtr);
    return el && typeof el.getContext === "function" ? el.getContext("2d") : null;
  }

  const web = {
    log(msgPtr) { logger(readStr(msgPtr)); },
    log_int(val) { logger(val); },
    dom_set_text(selPtr, txtPtr) {
      const el = qs(selPtr);
      if (el) el.textContent = readStr(txtPtr);
    },
    dom_get_text(selPtr) {
      const el = qs(selPtr);
      return writeStr(el ? (el.textContent ?? "") : "");
    },
    dom_get_value(selPtr) {
      const el = qs(selPtr);
      return writeStr(el ? (el.value ?? "") : "");
    },
    dom_set_value(selPtr, valPtr) {
      const el = qs(selPtr);
      if (el) el.value = readStr(valPtr);
    },
    dom_set_html(selPtr, htmlPtr) {
      const el = qs(selPtr);
      if (el) el.innerHTML = readStr(htmlPtr);
    },
    dom_add_class(selPtr, clsPtr) {
      const el = qs(selPtr);
      if (el?.classList) el.classList.add(readStr(clsPtr));
    },
    dom_remove_class(selPtr, clsPtr) {
      const el = qs(selPtr);
      if (el?.classList) el.classList.remove(readStr(clsPtr));
    },
    dom_set_attr(selPtr, keyPtr, valPtr) {
      const el = qs(selPtr);
      if (el?.setAttribute) el.setAttribute(readStr(keyPtr), readStr(valPtr));
    },
    dom_append(selPtr, htmlPtr) {
      const el = qs(selPtr);
      if (el?.insertAdjacentHTML) el.insertAdjacentHTML("beforeend", readStr(htmlPtr));
      else if (el) el.innerHTML = (el.innerHTML || "") + readStr(htmlPtr);
    },
    on_event(selPtr, evtPtr, cbPtr) {
      const el = qs(selPtr);
      const evt = readStr(evtPtr);
      const cbName = readStr(cbPtr);
      if (el?.addEventListener) {
        el.addEventListener(evt, () => {
          const fn = instance.exports[cbName];
          if (typeof fn === "function") fn();
        });
      }
    },
    fetch_get(urlPtr, cbPtr) {
      if (!fetcher) return;
      const url = readStr(urlPtr);
      const cbName = readStr(cbPtr);
      fetcher(url).then((r) => r.text()).then((body) => {
        const fn = instance.exports[cbName];
        if (typeof fn === "function") fn(writeStr(body));
      }).catch((err) => logger(`[blaze web.fetch_get] ${err}`));
    },
    fetch_post(urlPtr, bodyPtr, cbPtr) {
      if (!fetcher) return;
      const url = readStr(urlPtr);
      const body = readStr(bodyPtr);
      const cbName = readStr(cbPtr);
      fetcher(url, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body,
      }).then((r) => r.text()).then((resText) => {
        const fn = instance.exports[cbName];
        if (typeof fn === "function") fn(writeStr(resText));
      }).catch((err) => logger(`[blaze web.fetch_post] ${err}`));
    },
    ws_connect(urlPtr, cbPtr) {
      const WS = hostOverrides.WebSocket || (typeof WebSocket !== "undefined" ? WebSocket : null);
      if (!WS) return -1;
      const ws = new WS(readStr(urlPtr));
      const cbName = readStr(cbPtr);
      const id = sockets.length;
      sockets.push(ws);
      ws.onmessage = (ev) => {
        const fn = instance.exports[cbName];
        if (typeof fn === "function") fn(writeStr(String(ev.data ?? "")));
      };
      return id;
    },
    ws_send(handle, dataPtr) {
      const ws = sockets[handle];
      if (ws && ws.readyState === 1) ws.send(readStr(dataPtr));
    },
    ws_connect_bin(urlPtr, cbPtr) {
      const WS = hostOverrides.WebSocket || (typeof WebSocket !== "undefined" ? WebSocket : null);
      if (!WS) return -1;
      const ws = new WS(readStr(urlPtr));
      ws.binaryType = "arraybuffer";
      const cbName = readStr(cbPtr);
      const id = sockets.length;
      sockets.push(ws);
      ws.onmessage = async (ev) => {
        const fn = instance.exports[cbName];
        if (typeof fn !== "function") return;
        let raw;
        if (ev.data instanceof ArrayBuffer) {
          raw = new Uint8Array(ev.data);
        } else if (ArrayBuffer.isView(ev.data)) {
          raw = new Uint8Array(ev.data.buffer, ev.data.byteOffset, ev.data.byteLength);
        } else if (ev.data && typeof ev.data.arrayBuffer === "function") {
          raw = new Uint8Array(await ev.data.arrayBuffer());
        } else {
          raw = encoder.encode(String(ev.data ?? ""));
        }
        const markFn = instance.exports.blaze_heap_mark;
        const restFn = instance.exports.blaze_heap_restore;
        const mark = typeof markFn === "function" ? markFn() : null;
        const ptr = instance.exports.blaze_alloc(raw.length);
        memU8().set(raw, ptr);
        try {
          fn(ptr, raw.length);
        } finally {
          if (mark !== null && typeof restFn === "function") restFn(mark);
        }
      };
      return id;
    },
    ws_send_bytes(handle, ptr, len) {
      const ws = sockets[handle];
      if (ws && ws.readyState === 1) {
        const slice = memU8().slice(ptr, ptr + len);
        ws.send(slice);
      }
    },
    canvas_clear(selPtr, colorPtr) {
      const el = qs(selPtr);
      const c = ctx2d(selPtr);
      if (el && c) {
        c.fillStyle = readStr(colorPtr);
        c.fillRect(0, 0, el.width || 300, el.height || 150);
      }
    },
    canvas_fill_rect(selPtr, x, y, w, h, colorPtr) {
      const c = ctx2d(selPtr);
      if (c) {
        c.fillStyle = readStr(colorPtr);
        c.fillRect(x, y, w, h);
      }
    },
    canvas_fill_circle(selPtr, cx, cy, r, colorPtr) {
      const c = ctx2d(selPtr);
      if (c && typeof c.beginPath === "function") {
        c.fillStyle = readStr(colorPtr);
        c.beginPath();
        c.arc(cx, cy, r, 0, Math.PI * 2);
        c.fill();
      }
    },
    canvas_draw_text(selPtr, textPtr, x, y, colorPtr) {
      const c = ctx2d(selPtr);
      if (c) {
        c.fillStyle = readStr(colorPtr);
        if (typeof c.fillText === "function") c.fillText(readStr(textPtr), x, y);
      }
    },
    canvas_begin_path(selPtr) {
      const c = ctx2d(selPtr);
      if (c && typeof c.beginPath === "function") c.beginPath();
    },
    canvas_move_to(selPtr, x, y) {
      const c = ctx2d(selPtr);
      if (c && typeof c.moveTo === "function") c.moveTo(x, y);
    },
    canvas_line_to(selPtr, x, y) {
      const c = ctx2d(selPtr);
      if (c && typeof c.lineTo === "function") c.lineTo(x, y);
    },
    canvas_stroke(selPtr, colorPtr, width) {
      const c = ctx2d(selPtr);
      if (c && typeof c.stroke === "function") {
        c.strokeStyle = readStr(colorPtr);
        c.lineWidth = width;
        c.stroke();
      }
    },
    request_animation_frame(cbPtr) {
      const cbName = readStr(cbPtr);
      const sched = hostOverrides.requestAnimationFrame
        || (typeof requestAnimationFrame === "function" ? requestAnimationFrame : (f) => setTimeout(f, 16));
      sched(() => {
        const fn = instance.exports[cbName];
        if (typeof fn !== "function") return;
        const markFn = instance.exports.blaze_heap_mark;
        const restFn = instance.exports.blaze_heap_restore;
        const mark = typeof markFn === "function" ? markFn() : null;
        try {
          fn();
        } finally {
          if (mark !== null && typeof restFn === "function") restFn(mark);
        }
      });
    },
    ...hostOverrides.web,
  };

  const imports = {
    web,
    env: hostOverrides.env || {},
    ...hostOverrides.imports,
  };

  const result = await WebAssembly.instantiate(bytes, imports);
  instance = result.instance;

  return {
    instance,
    exports: instance.exports,
    readStr,
    writeStr,
    m0_crc16_ccitt(buf, count) { return instance.exports["m0_crc16_ccitt"](buf, count); },
    m0_pack_frame(frame, buf) { return instance.exports["m0_pack_frame"](frame, buf); },
    m0_verify_frame(buf) { return Boolean(instance.exports["m0_verify_frame"](buf)); },
    m0_unpack_frame(buf) { return instance.exports["m0_unpack_frame"](buf); },
    m0_cmd_checksum(buf) { return instance.exports["m0_cmd_checksum"](buf); },
    m0_pack_cmd(cmd_tag, arg, buf) { return instance.exports["m0_pack_cmd"](cmd_tag, arg, buf); },
    m0_verify_cmd(buf) { return Boolean(instance.exports["m0_verify_cmd"](buf)); },
    m0_unpack_cmd(buf) { return instance.exports["m0_unpack_cmd"](buf); },
    ingest_frame(buf, nbytes) { return instance.exports["ingest_frame"](buf, nbytes); },
    format_cmd_bytes(tag, arg, out_buf) { return instance.exports["format_cmd_bytes"](tag, arg, out_buf); },
    draw_scope() { return instance.exports["draw_scope"](); },
    get_total_frames() { return instance.exports["get_total_frames"](); },
    get_bad_crc_frames() { return instance.exports["get_bad_crc_frames"](); },
    get_last_pico_mv() { return instance.exports["get_last_pico_mv"](); },
    get_last_cpu_x100() { return instance.exports["get_last_cpu_x100"](); },
    get_last_mem_permille() { return instance.exports["get_last_mem_permille"](); },
    get_last_flags() { return instance.exports["get_last_flags"](); },
    get_last_crc16() { return instance.exports["get_last_crc16"](); },
    get_pico_sample(idx) { return instance.exports["get_pico_sample"](idx); },
    get_mem_sample(idx) { return instance.exports["get_mem_sample"](idx); },
  };
}
