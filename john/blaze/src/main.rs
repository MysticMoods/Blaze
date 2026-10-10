// 1. Declare all your modules first
mod lexer;
mod ast;
mod parser;
mod typechecker;
mod compiler;
mod fmt;
mod targets;
mod bundle;
mod builtins;
mod callbacks;
mod aio;
mod lang;
mod names;
mod resolver;
mod fxhash;
mod fieldmap;
mod files;
mod dataclass;
mod format_spec;
mod lambda;
mod instructions;
mod vm;
mod stdlib;
pub mod ffi;
pub mod bpm;
pub mod codegen;
// The IDLE editor is a Win32 application; there is no portable equivalent.
#[cfg(windows)]
pub mod idle;

// 2. Import everything you need from them
use lexer::Token;
use chumsky::{Parser, Stream}; 
use logos::Logos;
use std::env;
use std::fs;
use std::path::Path;
use crate::instructions::Instruction;
use std::io::Write;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Resolve a byte offset into (line, column, line text) for diagnostics.
fn line_col(code: &str, offset: usize) -> (usize, usize, &str) {
    let clamped = offset.min(code.len());
    let line_start = code[..clamped].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let line_num = code[..line_start].matches('\n').count() + 1;
    let line_end = code[line_start..]
        .find('\n')
        .map(|i| line_start + i)
        .unwrap_or(code.len());
    (line_num, clamped - line_start + 1, &code[line_start..line_end])
}

/// Print parser errors with a line, column, and source snippet rather than a
/// raw Debug dump. Full diagnostics (carets, error codes) come later.
fn report_parse_errors(code: &str, file: &str, errors: &[chumsky::error::Simple<Token>]) {
    for e in errors {
        let (line, col, text) = line_col(code, e.span().start);
        eprintln!("❌ Parse error at {}:{}:{}", file, line, col);
        // A custom reason says what is wrong in words; the found token is only
        // where the parser gave up.
        if let chumsky::error::SimpleReason::Custom(reason) = e.reason() {
            eprintln!("   {}", reason);
        } else {
            match e.found() {
                Some(tok) => eprintln!("   unexpected {:?}", tok),
                None => eprintln!("   unexpected end of input"),
            }
        }
        if !text.trim().is_empty() {
            eprintln!("   {}", text.trim_end());
        }
    }
}

/// Report input the lexer could not tokenize, returning whether there was any.
///
/// Checked before every parse: the token stream handed to the parser has these
/// filtered out, so without this an invalid character is silently dropped and
/// the program that runs is not the one on the page.
fn report_invalid_input(code: &str, file: &str) -> bool {
    let bad = lexer::invalid_spans(code);
    for span in &bad {
        let (line, col, text) = line_col(code, span.start);
        eprintln!("❌ Invalid input at {}:{}:{}", file, line, col);
        eprintln!("   {}", lexer::describe_invalid(&code[span.clone()]));
        if !text.trim().is_empty() {
            eprintln!("   {}", text.trim_end());
        }
    }
    !bad.is_empty()
}

/// Parse-check a program and return the first error's line, column, and byte
/// offset, or `None` if it parses.
///
/// Separate from `parse_program` because IDLE has to *place* the error — it puts
/// the caret on it — rather than print it, and printing is all a CLI needs.
#[cfg(windows)]
pub fn parse_errors(code: &str) -> Option<(usize, usize, usize)> {
    if let Some(bad) = lexer::invalid_spans(code).first() {
        let (line, column, _) = line_col(code, bad.start);
        return Some((line, column, bad.start));
    }
    let iter = Token::lexer(code).spanned().filter_map(|(t, s)| match t {
        Ok(token) => Some((token, s)),
        Err(_) => None,
    });
    let stream = Stream::from_iter(code.len()..code.len(), iter);
    match parser::program_parser().parse(stream) {
        Ok(_) => None,
        Err(errors) => errors.first().map(|e| {
            let offset = e.span().start;
            let (line, column, _) = line_col(code, offset);
            (line, column, offset)
        }),
    }
}

/// Lex and parse a whole program, reporting errors against `file`.
///
/// The lex-then-`Stream`-then-parse dance was written out at five call sites and
/// is now written once. `None` means it has already been reported.
fn parse_program(code: &str, file: &str) -> Option<ast::Program> {
    if report_invalid_input(code, file) {
        return None;
    }
    let iter = Token::lexer(code).spanned().filter_map(|(t, s)| match t {
        Ok(token) => Some((token, s)),
        Err(_) => None,
    });
    let stream = Stream::from_iter(code.len()..code.len(), iter);
    match parser::program_parser().parse(stream) {
        Ok(tree) => Some(tree),
        Err(errs) => {
            report_parse_errors(code, file, &errs);
            None
        }
    }
}

/// How many unsupported constructs to list before summarising the rest. A file
/// written for the interpreter can trip hundreds; the first few are enough to
/// show what is missing.
const MAX_REPORTED_UNSUPPORTED: usize = 10;

/// Report constructs the C backend cannot lower, in the same shape as a parse
/// error so the two read alike.
fn report_unsupported(code: &str, file: &str, items: &[codegen::Unsupported]) {
    eprintln!(
        "❌ {} construct{} in {} cannot be compiled to C:",
        items.len(),
        if items.len() == 1 { "" } else { "s" },
        file
    );
    for item in items.iter().take(MAX_REPORTED_UNSUPPORTED) {
        match &item.span {
            Some(span) => {
                let (line, col, text) = line_col(code, span.start);
                eprintln!("   {}:{}:{}: {}", file, line, col, item.what);
                if !text.trim().is_empty() {
                    eprintln!("      {}", text.trim());
                }
            }
            None => eprintln!("   {}", item.what),
        }
    }
    if items.len() > MAX_REPORTED_UNSUPPORTED {
        eprintln!("   ... and {} more", items.len() - MAX_REPORTED_UNSUPPORTED);
    }
    eprintln!("   The C backend covers a subset of Blaze. Use `blaze run` instead.");
}

/// `blaze idle [file]`. A file argument is resolved the same way `run` resolves
/// one, so `blaze idle app` opens `app.bl`.
#[cfg(windows)]
fn run_idle_command(args: &[String]) -> bool {
    let path = match args.first() {
        None => None,
        Some(name) => match targets::resolve_blaze_file(name) {
            Ok(path) => Some(path),
            Err(message) => {
                eprintln!("{}", message);
                return false;
            }
        },
    };
    idle::run_idle(path);
    true
}

#[cfg(not(windows))]
fn run_idle_command(_args: &[String]) -> bool {
    eprintln!("blaze idle is only available on Windows.");
    false
}

fn print_usage() {
    println!("🔥 Blaze Programming Language 🔥");
    println!("Usage:");
    println!("  blaze run <file>          Compile and execute a Blaze script");
    println!("  blaze compile [target] <file>");
    println!("                            Build a script. Targets: {}", targets::Target::ALL);
    println!("                            (no target means C source, and no C compiler is run)");
    println!("  blaze fmt <path>...       Format .bl files in place (--check to only report)");
    println!("  blaze install <package>   Install a package from GitHub or direct URL");
    println!("  blaze test                Run all test_*.bl files in the tests/ directory");
    println!("  blaze lsp                 Run the language server on stdin/stdout (for editors)");
    println!("  blaze idle [file]         Start the GUI code editor (IDLE, Windows only)");
    println!("  blaze version             Print Blaze version");
    println!("  blaze                     Start the interactive REPL");
}

/// Restore the default disposition for `SIGPIPE`.
///
/// Rust's runtime ignores it, so writing to a closed pipe returns `EPIPE` and
/// `println!` *panics*: `blaze run x.bl | head` printed a Rust panic and a
/// backtrace note instead of exiting quietly like every other command-line
/// tool. Only reachable on Unix, and only observable there — which is why it
/// went unnoticed until the first real Linux build.
#[cfg(unix)]
fn quiet_broken_pipe() {
    // Safe: setting a signal disposition to SIG_DFL before any threads exist.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}

#[cfg(not(unix))]
fn quiet_broken_pipe() {}

/// Run the interpreter on a thread with a deliberately large stack.
///
/// Windows gives the main thread 1 MB, and `VM::run_until`'s frame is roughly
/// 145 KB — one giant `match` over every instruction. Seven nested `call_value`
/// re-entries (a builtin calling Blaze code that calls another such builtin) were
/// enough to exhaust it and *abort the process*, which no `catch` can intercept.
/// The same budget is shared by the other natively recursive walks:
/// `format_value`, the collector's `mark`, and the AST passes.
///
/// This is the outer guard; `MAX_NATIVE_DEPTH` in [vm.rs](src/vm.rs) is the inner
/// one that turns runaway nesting into a catchable error well before the stack
/// runs out. Both are needed: the limit alone cannot help if the budget is too
/// small for even shallow nesting, and a big stack alone only moves the abort.
///
/// 64 MB is *reserved* address space, not committed memory, so the cost of
/// asking for it is nil on a 64-bit host.
fn on_big_stack(what: impl FnOnce() -> bool + Send + 'static) -> bool {
    const STACK_BYTES: usize = 64 * 1024 * 1024;
    match std::thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(what)
    {
        // A panic on the interpreter thread has already printed its own message.
        Ok(handle) => handle.join().unwrap_or(false),
        Err(e) => {
            eprintln!("Failed to start the interpreter thread: {}", e);
            false
        }
    }
}

fn main() {
    quiet_broken_pipe();

    let args: Vec<String> = env::args().collect();

    // A bundled executable carries its own program, so it never reads a
    // subcommand: `myapp --flag` must reach the *script* as `--flag`, not be
    // read as a mistyped `blaze` command. Checked before anything else for that
    // reason. An ordinary `blaze` binary has no payload and falls straight
    // through.
    if let Some(script) = bundle::embedded_script() {
        let _ = stdlib::SCRIPT_ARGS.set(args.clone());
        let name = args
            .first()
            .cloned()
            .unwrap_or_else(|| "bundle".to_string());
        let ok = on_big_stack(move || run_source(&script, &name));
        std::process::exit(if ok { 0 } else { 1 });
    }

    if args.len() < 2 {
        on_big_stack(|| {
            run_repl();
            true
        });
        return;
    }

    let command = &args[1];

    let ok = match command.as_str() {
        "run" => {
            if args.len() < 3 {
                eprintln!("Usage: blaze run <file.bl> [args...]");
                false
            } else {
                match targets::resolve_blaze_file(&args[2]) {
                    Err(message) => {
                        eprintln!("{}", message);
                        false
                    }
                    Ok(path) => {
                        // Everything from the script path onward belongs to the
                        // script, so `blaze run x.bl --flag` gives it argv ==
                        // ["x.bl", "--flag"]. The *resolved* path goes in, so a
                        // script reading `sys.argv[0]` sees a name that exists.
                        let path = path.display().to_string();
                        let mut argv = vec![path.clone()];
                        argv.extend(args[3..].iter().cloned());
                        let _ = stdlib::SCRIPT_ARGS.set(argv);
                        on_big_stack(move || run_file(&path))
                    }
                }
            }
        }
        "compile" => targets::run(&args[2..]),
        "version" => {
            println!("Blaze Version {}", VERSION);
            true
        }
        "install" => {
            if args.len() < 3 {
                eprintln!("Usage: blaze install <package-name>");
                false
            } else if let Err(e) = bpm::install_package(&args[2]) {
                eprintln!("Failed to install: {}", e);
                false
            } else {
                true
            }
        }
        "fmt" => run_fmt(&args[2..]),
        // The language server, for an editor to start: `lsp/server.bl`,
        // compiled into the binary so an installed `blaze` needs nothing else.
        "lsp" => {
            let _ = stdlib::SCRIPT_ARGS.set(vec!["blaze-lsp".to_string()]);
            on_big_stack(|| run_source(LANGUAGE_SERVER, "<blaze lsp>"))
        }
        "test" => on_big_stack(run_tests),
        // Not on the interpreter thread: the editor owns the GUI message loop,
        // and it embeds no VM -- it shells out to `blaze run`, which gets its own.
        "idle" => run_idle_command(&args[2..]),
        "-v" | "--version" => {
            println!("Blaze Version {}", VERSION);
            true
        }
        _ => {
            // Shorthand: `blaze app.bl` and `blaze app` both run the script,
            // as long as one exists. A word that names no file is a mistyped
            // command, and is reported as one.
            match targets::resolve_blaze_file(command) {
                Ok(path) => {
                    let path = path.display().to_string();
                    let mut argv = vec![path.clone()];
                    argv.extend(args[2..].iter().cloned());
                    let _ = stdlib::SCRIPT_ARGS.set(argv);
                    on_big_stack(move || run_file(&path))
                }
                Err(_) => {
                    eprintln!("Unknown command: {}", command);
                    print_usage();
                    false
                }
            }
        }
    };

    if !ok {
        std::process::exit(1);
    }
}

/// The language server's source, run by `blaze lsp`.
const LANGUAGE_SERVER: &str = include_str!("../lsp/server.bl");

fn run_file(file_path: &str) -> bool {
    let path = Path::new(file_path);
    // A `.bl` path is source, whatever its bytes: the user named a script.
    if !targets::is_source_path(path) {
        // A bundle carries its own script, which runs here exactly as it would
        // by launching the bundle.
        if let Some(script) = bundle::payload_of(path) {
            return run_source(&script, file_path);
        }
        if targets::is_binary_executable(path) {
            return run_native(path);
        }
    }

    let code = match fs::read_to_string(file_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("❌ Failed to read {}: {}", file_path, e);
            return false;
        }
    };
    run_source(&code, file_path)
}

/// Launch a native executable that `blaze run` resolved to, forwarding the
/// script arguments and the exit code.
///
/// The path is made absolute first, and that is the point of this function.
/// `Command::new("date")` does not mean `./date`: a bare name is looked up on
/// `PATH` (`execvp` on Unix), so `blaze run date` would run the system's `date`
/// rather than the file the resolver actually found. A path with a directory in
/// it is never searched for, on any platform.
fn run_native(path: &Path) -> bool {
    let program = if path.is_absolute() {
        path.to_path_buf()
    } else {
        match env::current_dir() {
            Ok(dir) => dir.join(path),
            Err(e) => {
                eprintln!("❌ Failed to execute {}: {}", path.display(), e);
                return false;
            }
        }
    };
    let args: Vec<String> = stdlib::SCRIPT_ARGS.get().cloned().unwrap_or_default();
    // `ETXTBSY` (26 on Linux and macOS) means some process still holds the file
    // open for writing -- typically a just-finished build, or a child forked
    // elsewhere in the writer between its `fork` and `exec`, which briefly
    // inherits the descriptor. It clears within milliseconds, so it is retried
    // rather than reported; the test suite's parallel threads hit it often.
    let mut status = std::process::Command::new(&program).args(args.iter().skip(1)).status();
    for attempt in 1..=20 {
        match &status {
            Err(e) if cfg!(unix) && e.raw_os_error() == Some(26) => {
                std::thread::sleep(std::time::Duration::from_millis(5 * attempt));
                status = std::process::Command::new(&program).args(args.iter().skip(1)).status();
            }
            _ => break,
        }
    }
    match status {
        Ok(status) if status.success() => true,
        Ok(status) => {
            // The program's own failure code, not a generic 1, so `blaze run tool`
            // is as scriptable as running `tool`. A signal has no code.
            std::io::stdout().flush().ok();
            std::process::exit(status.code().filter(|c| *c != 0).unwrap_or(1));
        }
        Err(e) => {
            eprintln!("❌ Failed to execute {}: {}", path.display(), e);
            false
        }
    }
}

/// Run a program already in hand.
///
/// Split out from `run_file` for the bundled executables, whose program comes
/// from their own tail rather than from disk -- everything after the read is the
/// same, and having one path is what keeps a bundle behaving exactly like
/// `blaze run` on the same script.
fn run_source(code: &str, file_path: &str) -> bool {
    let code = code.to_string();
    let _ = vm::GLOBAL_CODE.set(code.clone());
    let _ = vm::GLOBAL_FILE.set(file_path.to_string());

    let Some(ast_tree) = parse_program(&code, file_path) else {
        return false;
    };

    if let Err(e) = typechecker::check_program(&ast_tree) {
        match &e.span {
            Some(span) => {
                let (line, col, _) = line_col(&code, span.start);
                eprintln!("❌ Typechecker Error at {}:{}:{}: {}", file_path, line, col, e);
            }
            None => eprintln!("❌ Typechecker Error: {}", e),
        }
        return false;
    }

    // Type findings are advisory: reported, but never a reason to refuse to run.
    // A gap in inference must not block a working script.
    for warning in typechecker::collect_warnings(&ast_tree) {
        match &warning.span {
            Some(span) => {
                let (line, col, _) = line_col(&code, span.start);
                eprintln!("⚠️  {}:{}:{}: {}", file_path, line, col, warning.message);
            }
            None => eprintln!("⚠️  {}", warning.message),
        }
    }

    let bytecode = compiler::compile_to_bytecode(ast_tree, 0);

    let mut my_vm = vm::VM::new(&bytecode);
    if let Err(e) = my_vm.run() {
        eprintln!("💥 Runtime Error: {}", e);
        return false;
    }
    true
}

/// Whether `code` parses, reporting the errors if it does not.
///
/// `blaze fmt` checks this before touching a file. The formatter itself works on
/// tokens and would happily reindent a broken file, but its brace handling
/// assumes a well-formed program — and rewriting a file whose syntax the author
/// is still in the middle of fixing is not a service.
fn parses(code: &str, file: &str) -> bool {
    if report_invalid_input(code, file) {
        return false;
    }
    let iter = Token::lexer(code).spanned().filter_map(|(t, s)| match t {
        Ok(token) => Some((token, s)),
        Err(_) => None,
    });
    let stream = Stream::from_iter(code.len()..code.len(), iter);
    match parser::program_parser().parse(stream) {
        Ok(_) => true,
        Err(errs) => {
            report_parse_errors(code, file, &errs);
            false
        }
    }
}

/// Collect the `.bl` files a `blaze fmt` argument names: the file itself, or
/// every one beneath it if it is a directory.
///
/// Sorted, so a run over a directory reports in the same order on every machine —
/// the same reason `fs.read_dir` sorts.
fn gather_bl_files(path: &std::path::Path, out: &mut Vec<std::path::PathBuf>) -> bool {
    if path.is_file() {
        out.push(path.to_path_buf());
        return true;
    }
    if !path.is_dir() {
        eprintln!("❌ No such file or directory: {}", path.display());
        return false;
    }
    let entries = match fs::read_dir(path) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("❌ Failed to read {}: {}", path.display(), e);
            return false;
        }
    };
    let mut children: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    children.sort();
    let mut ok = true;
    for child in children {
        if child.is_dir() {
            ok &= gather_bl_files(&child, out);
        } else if child.extension().is_some_and(|e| e == "bl") {
            out.push(child);
        }
    }
    ok
}

/// `blaze fmt [--check] <path>...`
///
/// Two modes, and the difference is only what happens to a file that is not
/// already formatted: `--check` names it and fails, which is what a CI job wants;
/// the default rewrites it.
fn run_fmt(args: &[String]) -> bool {
    let check = args.iter().any(|a| a == "--check");
    let paths: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).collect();
    if let Some(bad) = args.iter().find(|a| a.starts_with("--") && *a != "--check") {
        eprintln!("Unknown option: {}", bad);
        return false;
    }
    if paths.is_empty() {
        eprintln!("Usage: blaze fmt [--check] <file.bl | directory>...");
        return false;
    }

    let mut files = Vec::new();
    let mut ok = true;
    for path in paths {
        ok &= gather_bl_files(std::path::Path::new(path), &mut files);
    }
    if !ok {
        return false;
    }

    let mut changed = 0usize;
    let mut failed = 0usize;
    for file in &files {
        let name = file.display().to_string();
        let code = match fs::read_to_string(file) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("❌ Failed to read {}: {}", name, e);
                failed += 1;
                continue;
            }
        };
        let formatted = match fmt::format(&code) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("❌ {}: {}", name, e);
                failed += 1;
                continue;
            }
        };
        if formatted == code {
            continue;
        }
        // Only reached for a file that would actually change, so a well-formatted
        // tree never pays for the parse.
        if !parses(&code, &name) {
            eprintln!("❌ {} does not parse; leaving it alone.", name);
            failed += 1;
            continue;
        }
        changed += 1;
        if check {
            println!("would reformat {}", name);
        } else if let Err(e) = fs::write(file, &formatted) {
            eprintln!("❌ Failed to write {}: {}", name, e);
            failed += 1;
        } else {
            println!("formatted {}", name);
        }
    }

    let verb = if check { "would be reformatted" } else { "reformatted" };
    println!(
        "{} file{} {}, {} already formatted.",
        changed,
        if changed == 1 { "" } else { "s" },
        verb,
        files.len() - changed - failed
    );
    failed == 0 && !(check && changed > 0)
}

/// The name a REPL entry's trailing expression is stored under, so its value
/// can be echoed. Not one a user could write by accident.
const REPL_VALUE: &str = "__repl_value__";

/// Whether `code` leaves a bracket open or ends on a decorator line -- the two
/// ways the REPL knows an entry continues on the next line. Blaze has no
/// statement terminator, so an unclosed `{` is the only reliable signal.
fn repl_needs_more(code: &str) -> bool {
    let mut depth = 0i64;
    for token in Token::lexer(code).flatten() {
        match token {
            Token::LeftBrace | Token::LeftParen | Token::LeftBracket => depth += 1,
            Token::RightBrace | Token::RightParen | Token::RightBracket => depth -= 1,
            _ => {}
        }
    }
    let last = code.trim_end().lines().last().unwrap_or("").trim_start();
    depth > 0 || last.starts_with('@')
}

fn run_repl() {
    use std::io::{self, BufRead, Write};

    println!("🔥 Blaze REPL v{} 🔥", VERSION);
    println!("Definitions, blocks, and imports all work; an open {{ continues the entry.");
    println!("Type 'exit' to quit.");

    let empty_prog = crate::compiler::CompiledProgram {
        instructions: vec![Instruction::Halt],
        instruction_spans: vec![std::ops::Range { start: 0, end: 0 }],
        functions: std::collections::HashMap::new(),
        function_params: std::collections::HashMap::new(),
        classes: std::collections::HashMap::new(),
        method_kinds: std::collections::HashMap::new(),
    };
    let mut vm = vm::VM::new(&empty_prog);
    let stdin = io::stdin();
    let mut lines = stdin.lock().lines();

    loop {
        // Gather one entry: a line, or as many as it takes to close what the
        // first one opened.
        let mut entry = String::new();
        loop {
            print!("{}", if entry.is_empty() { "blaze> " } else { "...    " });
            io::stdout().flush().ok();
            let Some(Ok(line)) = lines.next() else {
                println!();
                return;
            };
            if entry.is_empty() && line.trim() == "exit" {
                return;
            }
            entry.push_str(&line);
            entry.push('\n');
            if !repl_needs_more(&entry) {
                break;
            }
        }
        if entry.trim().is_empty() {
            continue;
        }
        let _ = vm::GLOBAL_CODE.set(entry.clone());

        let Some(mut program) = parse_program(&entry, "<stdin>") else {
            continue;
        };
        if let Err(e) = typechecker::check_program(&program) {
            eprintln!("❌ {}", e);
            continue;
        }
        // A trailing bare expression is echoed, as Python's REPL does. It is
        // compiled as an assignment so its value survives the run.
        let echo = matches!(
            program.statements.last().map(|s| &s.node),
            Some(ast::StatementNode::ExprStatement(_))
        );
        if echo {
            let last = program.statements.last_mut().expect("checked above");
            if let ast::StatementNode::ExprStatement(value) = last.node.clone() {
                last.node = ast::StatementNode::Assignment {
                    names: vec![REPL_VALUE.to_string()],
                    types: vec![None],
                    values: vec![value],
                    star: None,
                };
            }
        }

        let compiled = compiler::compile_to_bytecode(program, vm.instructions.len());
        if let Err(e) = vm.run_entry(&compiled, "<stdin>", &entry) {
            eprintln!("💥 Runtime Error: {}", e);
            vm.globals.remove(REPL_VALUE);
            continue;
        }
        if let Some(value) = vm.globals.remove(REPL_VALUE) {
            if !matches!(value, instructions::Value::Nil) {
                match vm.render(&value, true) {
                    Ok(text) => println!("{}", text),
                    Err(e) => eprintln!("💥 Runtime Error: {}", e),
                }
                vm.globals.insert("_".to_string(), value);
            }
        }
    }
}

fn run_tests() -> bool {
    println!("🔬 Running Blaze Tests...");
    let entries = match fs::read_dir("tests") {
        Ok(e) => e,
        Err(err) => {
            eprintln!("Failed to read tests directory: {}", err);
            return false;
        }
    };

    let mut test_files = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("test_") && name.ends_with(".bl") {
            test_files.push(format!("tests/{}", name));
        }
    }

    if test_files.is_empty() {
        println!("No test files matching 'test_*.bl' found.");
        return true;
    }

    let mut passed = 0;
    let mut failed = 0;

    for file in test_files {
        print!("Running test {}... ", file);
        std::io::stdout().flush().unwrap();
        
        let code = match fs::read_to_string(&file) {
            Ok(c) => c,
            Err(e) => {
                println!("❌ FAILED (Could not read file: {})", e);
                failed += 1;
                continue;
            }
        };

        if report_invalid_input(&code, &file) {
            println!("❌ FAILED (Invalid input)");
            failed += 1;
            continue;
        }
        let lex = Token::lexer(&code);
        let iter = lex.spanned().filter_map(|(t, s)| match t {
            Ok(token) => Some((token, s)),
            Err(_) => None,
        });
        let stream = Stream::from_iter(code.len()..code.len(), iter);

        match parser::program_parser().parse(stream) {
            Ok(ast_tree) => {
                if let Err(e) = typechecker::check_program(&ast_tree) {
                    println!("❌ FAILED (Typechecker Error: {})", e);
                    failed += 1;
                    continue;
                }

                let bytecode = compiler::compile_to_bytecode(ast_tree, 0);
                let mut my_vm = vm::VM::new(&bytecode);
                if let Err(e) = my_vm.run() {
                    println!("❌ FAILED (Runtime Error: {})", e);
                    failed += 1;
                } else {
                    println!("✅ PASSED");
                    passed += 1;
                }
            }
            Err(errs) => {
                println!("❌ FAILED (Parser Error)");
                report_parse_errors(&code, &file, &errs);
                failed += 1;
            }
        }
    }

    println!("\nTest Summary: {} passed, {} failed.", passed, failed);
    failed == 0
}
