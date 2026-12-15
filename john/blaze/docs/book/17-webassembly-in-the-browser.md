# 17. WebAssembly in the browser

## A compact program that a browser can run

WebAssembly (WASM) is a compact instruction format supported by modern
browsers. Blaze's `wasm32` target compiles a strictly typed subset to a
`.wasm` module. Exported functions are marked with `@wasm_export`; the browser
can call them through generated JavaScript glue.

<!-- test: wasm32 -->
```blaze
# @strict
@wasm_export("double")
def double(value: i32) -> i32 {
    return value * 2
}
```

After building the module, calling `double(21)` from JavaScript returns `42`.
The code is a complete module even though it has no command-line `main`.
Build it with `blaze build --target wasm32 counter.bl`. The build writes a
`.wasm` module and a companion `.wasm.js` loader.

The companion loader exports `loadBlazeWasm`. A browser client can instantiate
the module and call its named wrappers:

```javascript
import { loadBlazeWasm } from "./counter.wasm.js";
const app = await loadBlazeWasm("./counter.wasm");
console.log(app.double(21));
```

Expected browser console output:

```text
42
```

For HTML interaction, Blaze's `web` bindings provide DOM operations. The
generated JavaScript glue supplies the browser implementation for each
`web.*` function used in the module:

<!-- test: wasm32 -->
```blaze
import web

@wasm_export("init")
def init() -> nil {
    web.dom_set_text("#status", "Blaze is ready")
}
```

Calling `app.init()` changes the text in the page element whose id is `status`.
An HTML page needs that element before starting the module:

```html
<p id="status">Loading...</p>
<script type="module">
  import { loadBlazeWasm } from "./client.wasm.js";
  const app = await loadBlazeWasm("./client.wasm");
  app.init();
</script>
```

`blaze dev path/to/web-project` can rebuild a project's client and server while
serving the page; the project may contain `client.bl` and `server.bl`, or
explicit `--client`/`--server` paths. The WASM target is not the full VM:
untyped dynamic values and many general-purpose language features cannot be
lowered directly.

## Try it yourself

Export an `add` function and ask JavaScript to add 19 and 23.

**Solution program:**

<!-- test: wasm32 -->
```blaze
# @strict
@wasm_export("add")
def add(a: i32, b: i32) -> i32 {
    return a + b
}
```

Expected browser result from `app.add(19, 23)`:

```text
42
```

The build produces the same `.wasm` and JavaScript loader pair. The browser
passes two 32-bit integers to the exported function and receives their sum.
