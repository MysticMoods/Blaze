// 1. Declare all your modules first
mod lexer;
mod ast;
mod parser;
mod typechecker;
mod compiler;
mod fmt;
mod builtins;
mod callbacks;
mod aio;
mod resolver;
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
        match e.found() {
            Some(tok) => eprintln!("   unexpected {:?}", tok),
            None => eprintln!("   unexpected end of input"),
        }
        if !text.trim().is_empty() {
            eprintln!("   {}", text.trim_end());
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

#[cfg(windows)]
fn run_idle_command() -> bool {
    idle::run_idle();
    true
}

#[cfg(not(windows))]
fn run_idle_command() -> bool {
    eprintln!("blaze idle is only available on Windows.");
    false
}

fn print_usage() {
    println!("🔥 Blaze Programming Language 🔥");
    println!("Usage:");
    println!("  blaze run <file.bl>       Compile and execute a Blaze script");
    println!("  blaze compile <file.bl>   Compile a Blaze script to native C code");
    println!("  blaze fmt <path>...       Format .bl files in place (--check to only report)");
    println!("  blaze install <package>   Install a package from GitHub or direct URL");
    println!("  blaze test                Run all test_*.bl files in the tests/ directory");
    println!("  blaze idle                Start the GUI code editor (IDLE, Windows only)");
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
                // Everything from the script path onward belongs to the script,
                // so `blaze run x.bl --flag` gives it argv == ["x.bl", "--flag"].
                let _ = stdlib::SCRIPT_ARGS.set(args[2..].to_vec());
                let path = args[2].clone();
                on_big_stack(move || run_file(&path))
            }
        }
        "compile" => {
            if args.len() < 3 {
                eprintln!("Usage: blaze compile <file.bl>");
                false
            } else {
                compile_file(&args[2])
            }
        }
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
        "test" => on_big_stack(run_tests),
        // Not on the interpreter thread: the editor owns the GUI message loop,
        // and it embeds no VM -- it shells out to `blaze run`, which gets its own.
        "idle" => run_idle_command(),
        "-v" | "--version" => {
            println!("Blaze Version {}", VERSION);
            true
        }
        _ => {
            // Legacy/fallback: treat the first argument as a file if it has a .bl extension
            if command.ends_with(".bl") {
                let _ = stdlib::SCRIPT_ARGS.set(args[1..].to_vec());
                let path = command.clone();
                on_big_stack(move || run_file(&path))
            } else {
                eprintln!("Unknown command: {}", command);
                print_usage();
                false
            }
        }
    };

    if !ok {
        std::process::exit(1);
    }
}

fn run_file(file_path: &str) -> bool {
    let code = match fs::read_to_string(file_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("❌ Failed to read {}: {}", file_path, e);
            return false;
        }
    };
    let _ = vm::GLOBAL_CODE.set(code.clone());
    let _ = vm::GLOBAL_FILE.set(file_path.to_string());

    let lex = Token::lexer(&code);
    let iter = lex.spanned().filter_map(|(t, s)| match t {
        Ok(token) => Some((token, s)),
        Err(_) => None,
    });

    let stream = Stream::from_iter(code.len()..code.len(), iter);

    match parser::program_parser().parse(stream) {
        Ok(ast_tree) => {
            if let Err(e) = typechecker::check_program(&ast_tree) {
                eprintln!("❌ Typechecker Error: {}", e);
                return false;
            }

            // Type findings are advisory: reported, but never a reason to
            // refuse to run. A gap in inference must not block a working
            // script.
            for warning in typechecker::collect_warnings(&ast_tree) {
                eprintln!("⚠️  {}", warning.message);
            }

            // 3. Compile
            let bytecode = compiler::compile_to_bytecode(ast_tree, 0);

            // 4. Execute
            let mut my_vm = vm::VM::new(&bytecode);
            if let Err(e) = my_vm.run() {
                eprintln!("💥 Runtime Error: {}", e);
                return false;
            }
            true
        },
        Err(errs) => {
            report_parse_errors(&code, file_path, &errs);
            false
        }
    }
}

fn compile_file(file_path: &str) -> bool {
    let code = match fs::read_to_string(file_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("❌ Failed to read {}: {}", file_path, e);
            return false;
        }
    };
    let lex = Token::lexer(&code);
    let iter = lex.spanned().filter_map(|(t, s)| match t {
        Ok(token) => Some((token, s)),
        Err(_) => None,
    });
    let stream = Stream::from_iter(code.len()..code.len(), iter);

    match parser::program_parser().parse(stream) {
        Ok(ast_tree) => {
            // The backend covers a subset of the language. Anything outside it
            // must be refused here: emitting C that quietly drops a construct
            // is worse than not compiling at all.
            let unsupported = codegen::unsupported_constructs(&ast_tree);
            if !unsupported.is_empty() {
                report_unsupported(&code, file_path, &unsupported);
                return false;
            }

            let mut transpiler = codegen::Codegen::new();
            let c_code = transpiler.transpile(&ast_tree.functions, &ast_tree.classes, &ast_tree.statements);

            let out_c_path = std::path::Path::new(file_path).with_extension("c");
            if let Err(e) = fs::write(&out_c_path, c_code) {
                eprintln!("❌ Failed to write {}: {}", out_c_path.to_string_lossy(), e);
                return false;
            }
            println!("Successfully compiled to C: {}", out_c_path.to_string_lossy());
            eprintln!("⚠️  Note: this writes C source; it does not invoke a C compiler.");
            true
        }
        Err(errs) => {
            report_parse_errors(&code, file_path, &errs);
            false
        }
    }
}

/// Whether `code` parses, reporting the errors if it does not.
///
/// `blaze fmt` checks this before touching a file. The formatter itself works on
/// tokens and would happily reindent a broken file, but its brace handling
/// assumes a well-formed program — and rewriting a file whose syntax the author
/// is still in the middle of fixing is not a service.
fn parses(code: &str, file: &str) -> bool {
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

fn run_repl() {
    println!("🔥 Blaze REPL v{} 🔥", VERSION);
    println!("Type 'exit' to quit.");
    
    use std::io::{self, Write};
    let empty_prog = crate::compiler::CompiledProgram {
        instructions: vec![Instruction::Halt],
        instruction_spans: vec![0..0],
        functions: std::collections::HashMap::new(),
        function_params: std::collections::HashMap::new(),
        classes: std::collections::HashMap::new(),
        method_kinds: std::collections::HashMap::new(),
    };
    let mut vm = vm::VM::new(&empty_prog);
    
    loop {
        print!("blaze> ");
        io::stdout().flush().unwrap();
        
        let mut input = String::new();
        if io::stdin().read_line(&mut input).is_err() {
            break;
        }
        let trimmed = input.trim();
        if trimmed == "exit" {
            break;
        }
        if trimmed.is_empty() {
            continue;
        }
        
        let lex = Token::lexer(trimmed);
        let iter = lex.spanned().filter_map(|(t, s)| match t {
            Ok(token) => Some((token, s)),
            Err(_) => None,
        });
        let stream = Stream::from_iter(trimmed.len()..trimmed.len(), iter);
        match parser::statement_parser().parse(stream) {
            Ok(stmt) => {
                let _offset = vm.instructions.len();
                let mut insts = Vec::new();
                let mut spans = Vec::new();
                compiler::compile_statement(stmt, &mut insts, &mut spans);
                insts.push(Instruction::Halt);
                spans.push(0..0);
                
                vm.instructions.extend(insts);
                vm.instruction_spans.extend(spans);
                
                let _ = vm::GLOBAL_CODE.set(trimmed.to_string());
                
                if let Err(e) = vm.run() {
                    println!("💥 Error: {}", e);
                }
            }
            Err(errs) => {
                for e in errs {
                    println!("❌ Parser Error: {:?}", e);
                }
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
