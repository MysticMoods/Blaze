//! The embedding interface, used exactly as a host program would use it.

use blaze::embed::{Engine, Error, Stage, Value};

#[test]
fn code_runs_incrementally_and_definitions_persist() {
    let mut engine = Engine::new();
    engine.run("total = 0\ndef add(n) { global total; total += n; return total }").unwrap();
    engine.run("add(5)").unwrap();
    assert_eq!(engine.call("add", &[Value::Int(10)]).unwrap(), Value::Int(15));
    assert_eq!(engine.get("total").unwrap(), Some(Value::Int(15)));
    assert_eq!(engine.eval("total * 2").unwrap(), Value::Int(30));
    assert_eq!(engine.get("missing").unwrap(), None);
}

#[test]
fn classes_and_the_standard_library_work_inside() {
    let mut engine = Engine::new();
    engine
        .run(
            "from dataclasses import dataclass\nimport json\n\
             @dataclass\nclass P { x: int\n y: int = 0 }\n\
             def encoded() { return json.dumps({\"p\": repr(P(1, 2))}) }",
        )
        .unwrap();
    assert_eq!(engine.call("encoded", &[]).unwrap(), Value::from(r#"{"p": "P(x=1, y=2)"}"#));
}

#[test]
fn every_host_value_round_trips() {
    let mut engine = Engine::new();
    let big: num_bigint::BigInt = "123456789012345678901234567890".parse().unwrap();
    let values = vec![
        Value::Nil,
        Value::Bool(true),
        Value::Int(-7),
        Value::BigInt(big),
        Value::Float(2.5),
        Value::from("héllo"),
        Value::Bytes(vec![0, 255]),
        Value::List(vec![Value::Int(1), Value::List(vec![])]),
        Value::Tuple(vec![Value::Int(1), Value::from("a")]),
        Value::Set(vec![Value::Int(1), Value::Int(2)]),
        // Insertion order, not sorted: "b" first.
        Value::Dict(vec![(Value::from("b"), Value::Int(1)), (Value::from("a"), Value::Int(2))]),
    ];
    for value in values {
        engine.set("v", value.clone()).unwrap();
        assert_eq!(engine.get("v").unwrap(), Some(value.clone()));
        assert_eq!(engine.eval("v").unwrap(), value);
    }
    // A range has no host form of its own and arrives as its elements.
    assert_eq!(engine.eval("range(3)").unwrap(), Value::from(vec![0i64, 1, 2]));
}

#[test]
fn a_syntax_error_is_placed_and_nothing_runs() {
    let mut engine = Engine::new();
    let err = engine.run("x = 1\ny = (2 +\n").unwrap_err();
    assert_eq!(err.stage, Stage::Syntax);
    assert_eq!(err.kind, "SyntaxError");
    assert!(err.line.is_some() && err.column.is_some(), "{:?}", err);
    assert_eq!(engine.get("x").unwrap(), None, "a program that does not parse must not run at all");

    let bad = engine.run("x = 10 $ 3").unwrap_err();
    assert_eq!((bad.stage, bad.line, bad.column), (Stage::Syntax, Some(1), Some(8)));
}

#[test]
fn a_runtime_error_is_typed_and_the_engine_survives_it() {
    let mut engine = Engine::new();
    engine.run("def f(d) {\n    return d[\"missing\"]\n}").unwrap();
    let err = engine.call("f", &[Value::Dict(vec![])]).unwrap_err();
    assert_eq!((err.stage, err.kind.as_str()), (Stage::Runtime, "KeyError"), "{:?}", err);

    let err = engine.run("y = 1\nz = 1 // 0").unwrap_err();
    assert_eq!(err.kind, "ZeroDivisionError");
    assert_eq!(err.line, Some(2), "{:?}", err);
    assert!(err.traceback.as_deref().is_some_and(|t| t.contains("<embed>")), "{:?}", err);

    // Nothing left over from the failures: the engine keeps working, and what
    // ran before the error stands, as in a REPL.
    assert_eq!(engine.get("y").unwrap(), Some(Value::Int(1)));
    assert_eq!(engine.eval("1 + 1").unwrap(), Value::Int(2));

    let thrown = engine.run("class Bad extends ValueError { }\nthrow Bad(\"no\")").unwrap_err();
    assert_eq!((thrown.kind.as_str(), thrown.message.as_str()), ("Bad", "no"), "{:?}", thrown);
}

#[test]
fn host_functions_are_callable_and_their_errors_are_catchable() {
    let mut engine = Engine::new();
    engine.register("double", |args| match args {
        [Value::Int(n)] => Ok(Value::Int(n * 2)),
        _ => Err(Error::runtime("TypeError", "double() takes one int")),
    });
    engine.register("lookup", |args| match args {
        [Value::Str(key)] if key == "known" => Ok(Value::from(vec![1i64, 2])),
        _ => Err(Error::runtime("KeyError", "no such key")),
    });
    assert_eq!(engine.eval("double(21)").unwrap(), Value::Int(42));
    assert_eq!(engine.eval("[double(x) for x in lookup(\"known\")]").unwrap(), Value::from(vec![2i64, 4]));
    // Raised with its kind, so Blaze code can catch it by type.
    engine
        .run("try { lookup(\"other\") } catch e (KeyError) { caught = e.message }")
        .unwrap();
    assert_eq!(engine.get("caught").unwrap(), Some(Value::from("no such key")));
    let err = engine.eval("double(\"x\")").unwrap_err();
    assert_eq!((err.kind.as_str(), err.message.as_str()), ("TypeError", "double() takes one int"));
}

#[test]
fn engines_in_one_thread_are_independent() {
    let mut a = Engine::new();
    let mut b = Engine::new();
    a.run("name = \"a\"\nclass P { def __eq__(self, o) { return true } }").unwrap();
    b.run("name = \"b\"\nclass P { def __init__(self, x) { self.x = x }\n def __eq__(self, o) { return self.x == o.x }\n def __hash__(self) { return hash(self.x) } }").unwrap();
    // Allocation-heavy work in one, while the other holds data.
    a.run("data = [[i] for i in range(500)]").unwrap();
    b.run("for i in range(50000) { x = [i]; y = {\"k\": x} }").unwrap();
    assert_eq!(a.eval("len([d for d in data if len(d) == 1])").unwrap(), Value::Int(500));
    assert_eq!(b.eval("len({P(1): 1, P(1): 2})").unwrap(), Value::Int(1));
    assert_eq!(a.get("name").unwrap(), Some(Value::from("a")));
    assert_eq!(b.get("name").unwrap(), Some(Value::from("b")));
    drop(a);
    assert_eq!(b.eval("name").unwrap(), Value::from("b"), "dropping one engine must not touch another");
}

#[test]
fn what_cannot_cross_the_boundary_is_refused_not_mangled() {
    let mut engine = Engine::new();
    engine.run("def f() { return 1 }\nclass C { }\nloop = [1]\nloop.append(loop)").unwrap();
    assert_eq!(engine.eval("f").unwrap_err().kind, "TypeError");
    // Defined, so not `None`, but with no host form.
    assert_eq!(engine.get("f").unwrap_err().kind, "TypeError");
    assert_eq!(engine.eval("C()").unwrap_err().kind, "TypeError");
    assert_eq!(engine.get("loop").unwrap_err().kind, "ValueError");
    // eval takes exactly one expression.
    assert_eq!(engine.eval("x = 1").unwrap_err().stage, Stage::Syntax);
    assert_eq!(engine.call("nothing", &[]).unwrap_err().kind, "NameError");
}

#[test]
fn checker_warnings_are_reported_but_do_not_stop_the_code() {
    let mut engine = Engine::new();
    engine.run("def f(n: int) -> int { return n }\nr = f(\"text\")").unwrap();
    assert_eq!(engine.get("r").unwrap(), Some(Value::from("text")));
    assert!(!engine.warnings().is_empty());
}
