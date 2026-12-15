//! The language server in `lsp/`, driven over real pipes as an editor would —
//! started the way an editor starts it, as `blaze lsp`.
//!
//! Each test writes a whole session to the server's stdin, lets it run to
//! `exit`, and then reads every framed message it wrote. Framing is checked
//! strictly — a `Content-Length` that counted characters instead of bytes would
//! misparse the next message here exactly as it would in VS Code.

use serde_json::{json, Value};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

const BLAZE: &str = env!("CARGO_BIN_EXE_blaze");

fn frame(message: &Value) -> Vec<u8> {
    let body = serde_json::to_vec(message).unwrap();
    let mut out = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    out.extend(body);
    out
}

/// Split the server's stdout back into messages, failing on any framing error.
fn unframe(mut bytes: &[u8]) -> Vec<Value> {
    let mut messages = Vec::new();
    while !bytes.is_empty() {
        let header_end = bytes
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("a header terminated by a blank line");
        let header = std::str::from_utf8(&bytes[..header_end]).unwrap();
        let length: usize = header
            .strip_prefix("Content-Length: ")
            .expect("a Content-Length header")
            .parse()
            .unwrap();
        let body = &bytes[header_end + 4..header_end + 4 + length];
        messages.push(serde_json::from_slice(body).expect("a JSON body of exactly that length"));
        bytes = &bytes[header_end + 4 + length..];
    }
    messages
}

/// Run a session: the given messages, then `shutdown` and `exit`.
fn session(input: &[u8]) -> (Vec<Value>, Option<i32>, String) {
    session_with(&["lsp"], input)
}

fn session_with(command: &[&str], input: &[u8]) -> (Vec<Value>, Option<i32>, String) {
    let mut child = Command::new(BLAZE)
        .args(command)
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the server");
    child.stdin.take().unwrap().write_all(input).unwrap();
    let output = child.wait_with_output().unwrap();
    (
        unframe(&output.stdout),
        output.status.code(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn shutdown_and_exit() -> Vec<u8> {
    let mut out = frame(&json!({"jsonrpc": "2.0", "id": 99, "method": "shutdown"}));
    out.extend(frame(&json!({"jsonrpc": "2.0", "method": "exit"})));
    out
}

fn open(uri: &str, text: &str) -> Value {
    json!({"jsonrpc": "2.0", "method": "textDocument/didOpen",
           "params": {"textDocument": {"uri": uri, "languageId": "blaze", "version": 1, "text": text}}})
}

fn change(uri: &str, version: i64, text: &str) -> Value {
    json!({"jsonrpc": "2.0", "method": "textDocument/didChange",
           "params": {"textDocument": {"uri": uri, "version": version},
                      "contentChanges": [{"text": text}]}})
}

fn diagnostics_for<'a>(messages: &'a [Value], uri: &str) -> Vec<&'a Value> {
    messages
        .iter()
        .filter(|m| m["method"] == "textDocument/publishDiagnostics" && m["params"]["uri"] == uri)
        .map(|m| &m["params"]["diagnostics"])
        .collect()
}

#[test]
fn a_session_publishes_diagnostics_as_the_document_changes() {
    let uri = "file:///work/app.bl";
    let mut input = frame(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                                  "params": {"capabilities": {}}}));
    input.extend(frame(&json!({"jsonrpc": "2.0", "method": "initialized", "params": {}})));
    // A parse error on the second line.
    input.extend(frame(&open(uri, "x = 1\nprint(x 2)\n")));
    // Fixed, but now a type warning — inside a block, so its position is the
    // inner statement's. The non-ASCII text makes byte and character counts
    // differ, in the input and in the diagnostic's message.
    input.extend(frame(&change(uri, 2, "s = \"é\"\nif true {\n    y = s // 2\n}\n")));
    // Invalid input: reported alone, and quoted in the message.
    input.extend(frame(&change(uri, 3, "z = 1 € 2\n")));
    // Clean.
    input.extend(frame(&change(uri, 4, "print(1)\n")));
    input.extend(shutdown_and_exit());

    let (messages, code, stderr) = session(&input);
    assert_eq!(code, Some(0), "{}", stderr);

    let init = &messages[0];
    assert_eq!(init["id"], 1);
    assert_eq!(init["result"]["capabilities"]["textDocumentSync"], 1);
    assert_eq!(init["result"]["serverInfo"]["name"], "blaze-lsp");

    let published = diagnostics_for(&messages, uri);
    assert_eq!(published.len(), 4, "{:#?}", messages);

    assert_eq!(published[0].as_array().unwrap().len(), 1);
    let parse_error = &published[0][0];
    assert_eq!(parse_error["severity"], 1);
    assert_eq!(parse_error["range"]["start"], json!({"line": 1, "character": 8}));
    assert_eq!(parse_error["message"], "unexpected \"2\"");

    let warning = &published[1][0];
    assert_eq!(warning["severity"], 2);
    assert_eq!(warning["range"]["start"], json!({"line": 2, "character": 4}));
    assert_eq!(warning["message"], "'//' expects numbers, got str and int");

    let invalid = &published[2][0];
    assert_eq!(invalid["severity"], 1);
    assert_eq!(invalid["range"]["start"], json!({"line": 0, "character": 6}));
    assert_eq!(invalid["range"]["end"], json!({"line": 0, "character": 7}));
    assert_eq!(invalid["message"], "unrecognized input \"€\"");

    assert_eq!(published[3], &json!([]));

    let shutdown = messages.last().unwrap();
    assert_eq!(shutdown["id"], 99);
    assert!(shutdown["result"].is_null());
    assert!(shutdown.as_object().unwrap().contains_key("result"));
}

#[test]
fn unknown_and_malformed_messages_do_not_stop_the_server() {
    let uri = "file:///work/b.bl";
    let mut input = frame(&json!({"jsonrpc": "2.0", "id": 1, "method": "textDocument/moniker", "params": {}}));
    // A notification it does not know is ignored, as the protocol requires.
    input.extend(frame(&json!({"jsonrpc": "2.0", "method": "$/cancelRequest", "params": {"id": 1}})));
    // A known notification with missing parameters fails inside the handler.
    input.extend(frame(&json!({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {}})));
    // The server is still working afterwards.
    input.extend(frame(&open(uri, "print(1)\n")));
    input.extend(frame(&json!({"jsonrpc": "2.0", "method": "textDocument/didClose",
                               "params": {"textDocument": {"uri": uri}}})));
    input.extend(shutdown_and_exit());

    let (messages, code, stderr) = session(&input);
    assert_eq!(code, Some(0), "{}", stderr);
    assert_eq!(messages[0]["id"], 1);
    assert_eq!(messages[0]["error"]["code"], -32601);
    // Opened clean, then closed with its squiggles cleared.
    assert_eq!(diagnostics_for(&messages, uri), vec![&json!([]), &json!([])]);
    assert!(stderr.contains("error handling textDocument/didOpen"), "{}", stderr);
}

#[test]
fn exiting_without_shutdown_is_an_error_exit() {
    let input = frame(&json!({"jsonrpc": "2.0", "method": "exit"}));
    let (_, code, _) = session(&input);
    assert_eq!(code, Some(1));
    // Losing the client mid-session likewise.
    let (_, code, _) = session(b"");
    assert_eq!(code, Some(1));
}

#[test]
fn an_undefined_name_is_a_warning_on_its_line() {
    let uri = "file:///work/typo.bl";
    // The typo stage one could not see: this parses, and failed only when run.
    let mut input = frame(&open(
        uri,
        "def total(items) {\n    sum = 0\n    for item in items {\n        sum += itme\n    }\n    return sum\n}\n",
    ));
    input.extend(shutdown_and_exit());
    let (messages, code, stderr) = session(&input);
    assert_eq!(code, Some(0), "{}", stderr);
    let published = diagnostics_for(&messages, uri);
    let found = published[0].as_array().unwrap();
    assert_eq!(found.len(), 1, "{:#?}", found);
    assert_eq!(found[0]["severity"], 2);
    assert_eq!(found[0]["range"]["start"], json!({"line": 3, "character": 8}));
    assert_eq!(found[0]["message"], "'itme' is not defined; did you mean 'item'?");
}

#[test]
fn the_outline_is_answered_as_document_symbols() {
    let uri = "file:///work/outline.bl";
    let mut input = frame(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                                  "params": {"capabilities": {}}}));
    input.extend(frame(&open(
        uri,
        "LIMIT = 3\nclass Box {\n    size = 1\n    def area(self) { return 2 }\n}\ndef helper(x) {\n    return x\n}\n",
    )));
    input.extend(frame(&json!({"jsonrpc": "2.0", "id": 2, "method": "textDocument/documentSymbol",
                               "params": {"textDocument": {"uri": uri}}})));
    // Broken text has no outline, and the request still gets an answer.
    input.extend(frame(&change(uri, 2, "def broken( {\n")));
    input.extend(frame(&json!({"jsonrpc": "2.0", "id": 3, "method": "textDocument/documentSymbol",
                               "params": {"textDocument": {"uri": uri}}})));
    input.extend(shutdown_and_exit());
    let (messages, code, stderr) = session(&input);
    assert_eq!(code, Some(0), "{}", stderr);

    assert_eq!(messages[0]["result"]["capabilities"]["documentSymbolProvider"], true);
    let answer = |id: i64| messages.iter().find(|m| m["id"] == id).expect("an answer");
    let symbols = &answer(2)["result"];
    let outline: Vec<(String, i64)> = symbols
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["name"].as_str().unwrap().to_string(), s["kind"].as_i64().unwrap()))
        .collect();
    assert_eq!(
        outline,
        vec![("LIMIT".into(), 13), ("Box".into(), 5), ("helper".into(), 12)]
    );
    let class = &symbols[1];
    assert_eq!(class["range"]["start"], json!({"line": 1, "character": 0}));
    assert_eq!(class["range"]["end"], json!({"line": 4, "character": 1}));
    assert_eq!(class["selectionRange"]["start"], json!({"line": 1, "character": 6}));
    let children: Vec<(&str, i64)> = class["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["name"].as_str().unwrap(), c["kind"].as_i64().unwrap()))
        .collect();
    assert_eq!(children, vec![("size", 8), ("area", 6)]);

    assert_eq!(answer(3)["result"], json!([]));
}

#[test]
fn go_to_definition_answers_with_a_location() {
    let uri = "file:///work/defs.bl";
    let text = "LIMIT = 3\ndef twice(n) {\n    return n * LIMIT\n}\nprint(twice(2))\n";
    let mut input = frame(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                                  "params": {"capabilities": {}}}));
    input.extend(frame(&open(uri, text)));
    let ask = |id: i64, line: i64, character: i64| {
        frame(&json!({"jsonrpc": "2.0", "id": id, "method": "textDocument/definition",
                      "params": {"textDocument": {"uri": uri},
                                 "position": {"line": line, "character": character}}}))
    };
    input.extend(ask(2, 2, 11)); // `n` in the body -> the parameter
    input.extend(ask(3, 2, 16)); // `LIMIT` -> the module variable
    input.extend(ask(4, 4, 7)); // `twice` in the call -> the def
    input.extend(ask(5, 4, 1)); // `print` -> a builtin: nowhere
    input.extend(shutdown_and_exit());
    let (messages, code, stderr) = session(&input);
    assert_eq!(code, Some(0), "{}", stderr);
    assert_eq!(messages[0]["result"]["capabilities"]["definitionProvider"], true);

    let answer = |id: i64| &messages.iter().find(|m| m["id"] == id).expect("an answer")["result"];
    let start = |id: i64| answer(id)["range"]["start"].clone();
    assert_eq!(answer(2)["uri"], uri);
    assert_eq!(start(2), json!({"line": 1, "character": 10}));
    assert_eq!(start(3), json!({"line": 0, "character": 0}));
    assert_eq!(start(4), json!({"line": 1, "character": 4}));
    assert!(answer(5).is_null());
}

#[test]
fn the_source_file_serves_the_same_as_the_embedded_copy() {
    // `blaze run lsp/server.bl` is how the server is worked on; `blaze lsp`
    // runs the copy compiled into the binary. The two must answer alike.
    let mut input = frame(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                                  "params": {"capabilities": {}}}));
    input.extend(frame(&open("file:///work/x.bl", "print(1 2)\n")));
    input.extend(shutdown_and_exit());
    let from_source = session_with(&["run", "lsp/server.bl"], &input);
    let embedded = session_with(&["lsp"], &input);
    assert_eq!(from_source.1, Some(0), "{}", from_source.2);
    assert_eq!(from_source.0, embedded.0);
}

#[test]
fn references_and_rename_over_the_protocol() {
    let uri = "file:///work/rename.bl";
    let text = "total = 0\ndef add(n) {\n    global total\n    total += n\n    return f\"{total}\"\n}\nprint(add(2), total)\n";
    let mut input = frame(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                                  "params": {"capabilities": {}}}));
    input.extend(frame(&open(uri, text)));
    let at = |line: i64, character: i64| json!({"textDocument": {"uri": uri},
                                                "position": {"line": line, "character": character}});
    let mut with = |id: i64, method: &str, params: Value| {
        input.extend(frame(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})));
    };
    let mut refs = at(3, 4);
    refs["context"] = json!({"includeDeclaration": false});
    with(2, "textDocument/references", at(3, 4));
    with(3, "textDocument/references", refs);
    with(4, "textDocument/prepareRename", at(6, 15));
    with(5, "textDocument/prepareRename", at(6, 1)); // `print`: a builtin
    let mut rename = at(0, 0);
    rename["newName"] = json!("sum_so_far");
    with(6, "textDocument/rename", rename);
    let mut clash = at(0, 0);
    clash["newName"] = json!("add");
    with(7, "textDocument/rename", clash);
    input.extend(shutdown_and_exit());

    let (messages, code, stderr) = session(&input);
    assert_eq!(code, Some(0), "{}", stderr);
    let caps = &messages[0]["result"]["capabilities"];
    assert_eq!(caps["referencesProvider"], true);
    assert_eq!(caps["renameProvider"]["prepareProvider"], true);
    let answer = |id: i64| messages.iter().find(|m| m["id"] == id).expect("an answer");
    let lines = |id: i64| -> Vec<(i64, i64)> {
        answer(id)["result"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| (l["range"]["start"]["line"].as_i64().unwrap(), l["range"]["start"]["character"].as_i64().unwrap()))
            .collect()
    };
    // The definition, `global`, `+=`, the f-string hole, and the final print.
    assert_eq!(lines(2), vec![(0, 0), (2, 11), (3, 4), (4, 14), (6, 14)]);
    assert_eq!(lines(3), vec![(2, 11), (3, 4), (4, 14), (6, 14)]);

    assert_eq!(answer(4)["result"]["start"], json!({"line": 6, "character": 14}));
    assert!(answer(5)["result"].is_null());

    let edits = answer(6)["result"]["changes"][uri].as_array().unwrap();
    assert_eq!(edits.len(), 5);
    assert!(edits.iter().all(|e| e["newText"] == "sum_so_far"));

    // A refusal is an error the editor can show, with the reason.
    assert_eq!(answer(7)["error"]["code"], -32803);
    assert_eq!(answer(7)["error"]["message"], "'add' is already used in this file");
}

#[test]
fn go_to_definition_crosses_into_an_imported_module() {
    let dir = std::env::temp_dir().join("blaze_lsp_cross_file dir");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("helpers.bl"), "def double(x) {\n    return x * 2\n}\n").unwrap();
    let main = dir.join("main.bl");
    let text = "import helpers\nprint(helpers.double(4))\n";
    std::fs::write(&main, text).unwrap();
    // As an editor sends it: `/`-separated, percent-encoded (the space in the
    // directory name, and on Windows the drive's colon).
    let file_uri = |path: &Path| {
        let mut text = path.display().to_string().replace('\\', "/");
        if !text.starts_with('/') {
            text.insert(0, '/');
        }
        format!("file://{}", text.replace(' ', "%20").replace(':', "%3A"))
    };
    let uri = file_uri(&main);

    let mut input = frame(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                                  "params": {"capabilities": {}}}));
    input.extend(frame(&open(&uri, text)));
    input.extend(frame(&json!({"jsonrpc": "2.0", "id": 2, "method": "textDocument/definition",
                               "params": {"textDocument": {"uri": uri},
                                          "position": {"line": 1, "character": 15}}})));
    input.extend(shutdown_and_exit());
    let (messages, code, stderr) = session(&input);
    assert_eq!(code, Some(0), "{}", stderr);

    let found = &messages.iter().find(|m| m["id"] == 2).unwrap()["result"];
    assert_eq!(found["uri"], file_uri(&dir.join("helpers.bl")).as_str());
    assert_eq!(found["range"]["start"], json!({"line": 0, "character": 4}));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn autocomplete_in_scope_and_after_dot() {
    let uri = "file:///work/app.bl";
    let text = "import math\n\ndef calc(radius) {\n    return math.pi * radius\n}\n";
    let mut input = frame(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                                  "params": {"capabilities": {}}}));
    input.extend(frame(&open(uri, text)));
    // In scope inside calc function
    input.extend(frame(&json!({"jsonrpc": "2.0", "id": 2, "method": "textDocument/completion",
                               "params": {"textDocument": {"uri": uri},
                                          "position": {"line": 3, "character": 11}}})));
    // After `math.`
    input.extend(frame(&json!({"jsonrpc": "2.0", "id": 3, "method": "textDocument/completion",
                               "params": {"textDocument": {"uri": uri},
                                          "position": {"line": 3, "character": 16}}})));
    input.extend(shutdown_and_exit());

    let (messages, code, stderr) = session(&input);
    assert_eq!(code, Some(0), "{}", stderr);
    let caps = &messages[0]["result"]["capabilities"];
    assert!(caps.get("completionProvider").is_some());

    let answer = |id: i64| messages.iter().find(|m| m["id"] == id).expect("an answer");
    let labels = |id: i64| -> Vec<String> {
        answer(id)["result"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["label"].as_str().unwrap().to_string())
            .collect()
    };
    let in_scope = labels(2);
    assert!(in_scope.contains(&"radius".to_string()));
    assert!(in_scope.contains(&"calc".to_string()));
    assert!(in_scope.contains(&"math".to_string()));
    assert!(in_scope.contains(&"print".to_string()));
    assert!(in_scope.contains(&"return".to_string()));

    let math_members = labels(3);
    assert!(math_members.contains(&"pi".to_string()));
    assert!(math_members.contains(&"sqrt".to_string()));
    assert!(math_members.contains(&"sin".to_string()));
    assert!(!math_members.contains(&"radius".to_string()));
}

#[test]
fn hover_freestanding_diagnostics_and_auto_import_work() {
    let uri = "file:///work/fw.bl";
    let bad_freestanding = concat!(
        "# @freestanding\n",
        "struct Vec2 {\n",
        "    x: i32\n",
        "    y: i32\n",
        "}\n",
        "def add_one(n: i32) -> i32 {\n",
        "    \"\"\"Add one cleanly.\"\"\"\n",
        "    return n + 1\n",
        "}\n",
        "def leak(s: str) -> nil {\n",
        "    print(s)\n",
        "}\n",
        "r = add_one(4)\n",
        "v = Vec2(1, 2)\n",
    );
    let mut input = frame(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                                  "params": {"capabilities": {}}}));
    input.extend(frame(&open(uri, bad_freestanding)));
    // Hover on `add_one` call on line 12
    input.extend(frame(&json!({"jsonrpc": "2.0", "id": 2, "method": "textDocument/hover",
                               "params": {"textDocument": {"uri": uri},
                                          "position": {"line": 12, "character": 5}}})));
    // Hover on `Vec2` on line 13
    input.extend(frame(&json!({"jsonrpc": "2.0", "id": 3, "method": "textDocument/hover",
                               "params": {"textDocument": {"uri": uri},
                                          "position": {"line": 13, "character": 5}}})));
    // Completions should offer stdlib auto-import items (e.g. json with additionalTextEdits)
    input.extend(frame(&json!({"jsonrpc": "2.0", "id": 4, "method": "textDocument/completion",
                               "params": {"textDocument": {"uri": uri},
                                          "position": {"line": 12, "character": 0}}})));
    input.extend(shutdown_and_exit());

    let (messages, code, stderr) = session(&input);
    assert_eq!(code, Some(0), "{}", stderr);

    let caps = &messages[0]["result"]["capabilities"];
    assert_eq!(caps["hoverProvider"], true);

    let diags = diagnostics_for(&messages, uri);
    assert!(!diags.is_empty());
    let first_diags = diags[0].as_array().unwrap();
    assert!(
        first_diags.iter().any(|d| d["message"].as_str().unwrap().contains("hosted heap type 'str'")),
        "expected freestanding str diagnostic, got: {:?}",
        first_diags
    );

    let answer = |id: i64| messages.iter().find(|m| m["id"] == id).expect("an answer");
    let fn_hover = answer(2)["result"]["contents"]["value"].as_str().unwrap();
    assert!(fn_hover.contains("def add_one(n: i32) -> i32"), "{fn_hover}");
    assert!(fn_hover.contains("Add one cleanly."), "{fn_hover}");

    let struct_hover = answer(3)["result"]["contents"]["value"].as_str().unwrap();
    assert!(struct_hover.contains("struct Vec2"), "{struct_hover}");
    assert!(struct_hover.contains("x: i32"), "{struct_hover}");

    let comp_items = answer(4)["result"].as_array().unwrap();
    let json_item = comp_items
        .iter()
        .find(|i| i["label"] == "json")
        .expect("json auto-import item");
    assert_eq!(json_item["detail"], "auto-import module");
    assert_eq!(json_item["additionalTextEdits"][0]["newText"], "import json\n");
}
