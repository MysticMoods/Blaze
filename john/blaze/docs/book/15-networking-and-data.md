# 15. Networking and data

## Exchange a message, keep a record

Networking lets separate programs exchange bytes. A TCP server listens on an
address, accepts a connection, reads data, and writes a reply. HTTP is a
structured request-and-response conversation carried over a connection.
Blaze's `aio` module supplies async TCP operations. The following self-contained
example starts a local HTTP server and client on an automatically assigned
loopback port, then stores one fixed record in an in-memory SQLite database.

```blaze
import aio
import sqlite

async def serve(listener, db) {
    connection = await aio.tcp_accept(listener)
    request = (await aio.tcp_read(connection, 4096)).decode()
    if "GET /count " not in request {
        throw "unexpected request"
    }
    sqlite.execute(db, "INSERT INTO visits (name) VALUES ('reader')")
    rows = sqlite.query(db, "SELECT COUNT(*) AS total FROM visits")
    count = rows[0]["total"]
    response = f"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\ncount={count}"
    await aio.tcp_write(connection, response)
    aio.tcp_close(connection)
    aio.tcp_close(listener)
}

async def request(port) {
    connection = await aio.tcp_connect("127.0.0.1", port)
    await aio.tcp_write(connection, f"GET /count HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
    response = (await aio.tcp_read_all(connection)).decode()
    aio.tcp_close(connection)
    return response
}

async def main() {
    db = sqlite.connect(":memory:")
    sqlite.execute(db, "CREATE TABLE visits (name TEXT NOT NULL)")
    listener = aio.tcp_listen(0, "127.0.0.1")
    address = aio.local_address(listener)
    port = int(address.split(":")[1])
    server = aio.spawn(serve(listener, db))
    response = await request(port)
    await server
    rows = sqlite.query(db, "SELECT COUNT(*) AS total FROM visits")
    return {"response": response, "count": rows[0]["total"]}
}

result = aio.run(main())
print("HTTP status:", result["response"].split("\r\n")[0])
print("SQLite count:", result["count"])
```

Expected output:

```text
HTTP status: HTTP/1.1 200 OK
SQLite count: 1
```

Port zero asks the operating system for an available port; `local_address`
reports the chosen one. The server accepts one client, stores a fixed string,
and replies with the row count. The client sends an HTTP-shaped request over
TCP. This sample uses only loopback and no external service. `sqlite.query`
returns a list of dictionaries. The VM's `sqlite` module keeps its connection
handle internally and does not expose a `close` function.

The Native AOT library also includes `http_client` helpers (`get`, `post`, and
`parse_url`) and a POSIX extended-regular-expression wrapper (`regex`). The
client supports `http://` URLs, not HTTPS; do not send secrets over plain HTTP.
The regex wrapper uses the platform's C `regex.h`, so it belongs to Native AOT.
This second program parses a URL and extracts digit runs without contacting the
network:

<!-- test: native -->
```blaze
import http_client
import regex

parts = http_client.parse_url("http://example.test/items")
ids = regex.find_all("[0-9]+", "sensor 3, sensor 12")
print(parts["host"], parts["path"])
print(ids)
```

Expected output:

```text
example.test /items
[3, 12]
```

`parse_url` separates host and path. `find_all` returns every match as text;
the pattern uses POSIX ERE syntax. For persistence across program runs, use a
file path rather than `":memory:"`. `sqlite.execute` accepts raw SQL strings,
not parameter bindings, so never concatenate untrusted input into a query.

## Try it yourself

Change the server's inserted name to `"student"` and leave the count query
unchanged.

**Solution program:**

```blaze
import aio
import sqlite

async def serve(listener, db) {
    connection = await aio.tcp_accept(listener)
    await aio.tcp_read(connection, 4096)
    sqlite.execute(db, "INSERT INTO visits (name) VALUES ('student')")
    await aio.tcp_write(connection, "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
    aio.tcp_close(connection)
    aio.tcp_close(listener)
}

async def main() {
    db = sqlite.connect(":memory:")
    sqlite.execute(db, "CREATE TABLE visits (name TEXT NOT NULL)")
    listener = aio.tcp_listen(0, "127.0.0.1")
    port = int(aio.local_address(listener).split(":")[1])
    server = aio.spawn(serve(listener, db))
    client = await aio.tcp_connect("127.0.0.1", port)
    await aio.tcp_write(client, "GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
    await aio.tcp_read_all(client)
    aio.tcp_close(client)
    await server
    rows = sqlite.query(db, "SELECT name FROM visits")
    return rows[0]["name"]
}

print(aio.run(main()))
```

Expected output:

```text
student
```

The client task sends one local request; the server stores one fixed value and
responds. The final query reads back the stored name. Keeping the inserted
value constant also avoids turning raw SQL construction into an unsafe
user-input pattern.
