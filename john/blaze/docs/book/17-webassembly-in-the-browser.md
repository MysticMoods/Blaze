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

## What happens between source and browser

Think of a `.wasm` file as a portable instruction package and the
JavaScript loader as its adapter. The browser does not execute Blaze source
directly. The build turns a supported, strictly typed Blaze module into
WebAssembly and writes JavaScript wrappers for exported functions.

The browser example follows this path:

1. `blaze build --target wasm32 counter.bl` checks and compiles the module.
2. The browser loads `counter.wasm.js`, which contains generated glue.
3. `loadBlazeWasm` fetches and instantiates `counter.wasm`.
4. The loader returns an object named `app`.
5. JavaScript calls `app.double(21)`, which enters the exported Blaze
   function and returns an integer.

The name `"double"` in `@wasm_export("double")` becomes the browser-facing
method name. The Blaze function name may differ, but a short matching name
usually makes code easier to read.

## A minimal browser page

Save this HTML beside the generated files. The IDs and filenames must match
the module you built:

```html
<!doctype html>
<html>
  <body>
    <p id="status">Loading...</p>
    <script type="module">
      import { loadBlazeWasm } from "./client.wasm.js";
      const app = await loadBlazeWasm("./client.wasm");
      app.init();
    </script>
  </body>
</html>
```

The `client.bl` module must export an `init` function that updates `#status`,
as in the earlier example. Browsers usually block module loading from a
`file://` URL. Serve the folder over HTTP during development so the browser
can fetch both files with the right origin and MIME type.

`blaze dev` can build and serve a Blaze web project. For a small project, put
the client module in `client.bl` and the server module in `server.bl`, or
pass explicit `--client` and `--server` paths. The dev server is a
development convenience, not a production hosting service.

## Mini-program: update a page

The earlier `init` function is the complete Blaze side of a tiny page
application:

<!-- test: wasm32 -->
```blaze
import web

@wasm_export("init")
def init() -> nil {
    web.dom_set_text("#status", "Blaze is ready")
}
```

The matching page contains an element with `id="status"`. JavaScript calls
`app.init()` after loading the module; Blaze asks the browser binding to
replace that element's text. The program does not print to a terminal because
its output is the page change.

## Common mistakes

**Leaving off `# @strict` or concrete types.** WASM compilation needs
supported static types. Start with fixed-width values such as `i32` and make
the exported function signature explicit.

**Expecting a normal command-line `main`.** A browser module exposes
functions via `@wasm_export`; JavaScript decides when to call them.

**Loading the wrong generated filenames.** The HTML import and fetch path
must match the module's generated `.wasm.js` and `.wasm` names.

**Opening the HTML directly from disk.** Browsers restrict module and WASM
fetches from `file://`. Use `blaze dev` or another local HTTP server.

**Using a VM-only feature in a WASM function.** The `wasm32` backend supports
a typed subset, not the whole hosted VM. Read the build diagnostic and
rewrite the export using supported values.

**Expecting the compile check to test the page.** The verifier can build
WASM, but a browser still needs to load the page and run JavaScript. Check
the browser console and network panel for missing files or refused requests.

## Try it yourself 2

Export a function that converts a whole number of minutes to seconds.

**Solution program:**

<!-- test: wasm32 -->
```blaze
# @strict
@wasm_export("to_seconds")
def to_seconds(minutes: i32) -> i32 {
    return minutes * 60
}
```

Call `app.to_seconds(3)` in JavaScript; the result is `180`. The function
multiplies a 32-bit integer by 60 and returns a 32-bit integer.
