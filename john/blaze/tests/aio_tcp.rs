//! Integration tests for non-blocking `aio` TCP I/O and the `poll(2)` loop.

use blaze::embed::{Capability, Engine, Limits, Value};
use std::time::Duration;

#[test]
fn aio_http_json_sqlite_roundtrip() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/test_aio_http_sqlite.bl"),
    )
    .expect("read test_aio_http_sqlite.bl");

    let mut engine = Engine::with_capabilities(&[Capability::Network, Capability::Files]);
    engine.run(&source).expect("async HTTP + JSON + SQLite test should succeed");
    assert_eq!(engine.eval("count").unwrap(), Value::Int(2));
}

#[test]
fn aio_tcp_requires_network_capability() {
    let mut engine = Engine::new();
    // `aio.sleep` needs no network capability.
    engine
        .run("import aio\nasync def ok() { await aio.sleep(0)\nreturn 7 }\nres = aio.run(ok())")
        .unwrap();
    assert_eq!(engine.eval("res").unwrap(), Value::Int(7));

    // `aio.tcp_listen` and `aio.tcp_connect` require `Capability::Network`.
    let err = engine
        .run("import aio\nasync def deny() { return aio.tcp_listen(0) }\naio.run(deny())")
        .unwrap_err();
    assert_eq!(err.kind, "PermissionError");

    let err = engine
        .run("import aio\nasync def deny2() { return await aio.tcp_connect(\"127.0.0.1\", 1) }\naio.run(deny2())")
        .unwrap_err();
    assert_eq!(err.kind, "PermissionError");
}

#[test]
fn aio_tcp_does_not_starve_concurrent_timers_and_catches_errors() {
    let mut engine = Engine::with_capabilities(&[Capability::Network]);
    let src = r#"
import aio

events = []

async def sleeper() {
    await aio.sleep(0.01)
    events.append("timer")
    return "timer_ok"
}

async def tcp_roundtrip() {
    listener = aio.tcp_listen(0, "127.0.0.1")
    port = int(aio.local_address(listener).split(":")[1])

    async def server() {
        conn = await aio.tcp_accept(listener)
        msg = await aio.tcp_read(conn, 64)
        await aio.tcp_write(conn, msg.decode().upper())
        aio.tcp_close(conn)
        aio.tcp_close(listener)
    }

    async def client() {
        sock = await aio.tcp_connect("127.0.0.1", port)
        await aio.tcp_write(sock, "hello")
        reply = await aio.tcp_read_all(sock)
        aio.tcp_close(sock)
        events.append("tcp")
        return reply.decode()
    }

    _, out = await aio.gather(server(), client())
    return out
}

async def bad_connect() {
    # Bind and immediately close an ephemeral port so connect refuses quickly.
    l = aio.tcp_listen(0, "127.0.0.1")
    dead_port = int(aio.local_address(l).split(":")[1])
    aio.tcp_close(l)
    try {
        await aio.tcp_connect("127.0.0.1", dead_port)
        return "unexpected"
    } catch e {
        return "caught"
    }
}

async def main() {
    t, reply, err_res = await aio.gather(sleeper(), tcp_roundtrip(), bad_connect())
    return [t, reply, err_res]
}

result = aio.run(main())
"#;
    engine.run(src).unwrap();
    assert_eq!(
        engine.eval("result").unwrap(),
        Value::List(vec![
            Value::from("timer_ok"),
            Value::from("HELLO"),
            Value::from("caught"),
        ])
    );
}

#[test]
fn aio_poll_respects_sandbox_timeout() {
    let mut engine = Engine::with_capabilities(&[Capability::Network]);
    engine.set_limits(Limits {
        time: Some(Duration::from_millis(80)),
        ..Limits::default()
    });
    let err = engine
        .run(
            r#"
import aio
async def hang() {
    l = aio.tcp_listen(0, "127.0.0.1")
    await aio.tcp_accept(l)
}
aio.run(hang())
"#,
        )
        .unwrap_err();
    assert_eq!(err.kind, "TimeoutError", "unexpected error: {:?}", err);
}

#[test]
fn aio_channels_support_bounded_backpressure_close_and_errors() {
    let mut engine = Engine::new();
    let src = r#"
import aio

async def producer(ch, log) {
    for i in [10, 20, 30] {
        await ch.send(i)
        log.append(f"sent:{i}")
    }
    ch.close()
}

async def consumer(ch, out) {
    while true {
        item = await ch.recv()
        if item == nil {
            break
        }
        out.append(item)
        await aio.sleep(0)
    }
}

async def main() {
    ch = aio.channel(1)
    log = []
    out = []
    await aio.gather(producer(ch, log), consumer(ch, out))

    closed_err = ""
    try {
        await ch.send(99)
    } catch e {
        closed_err = e.message
    }
    return [out, "send on closed channel" in closed_err, len(log)]
}

res = aio.run(main())
"#;
    engine.run(src).unwrap();
    assert_eq!(
        engine.eval("res").unwrap(),
        Value::List(vec![
            Value::List(vec![Value::Int(10), Value::Int(20), Value::Int(30)]),
            Value::Bool(true),
            Value::Int(3),
        ])
    );
}
