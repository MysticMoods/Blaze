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

## Trace the request and response

The main program uses only the loopback address `127.0.0.1`, which means
client and server talk within the same computer. It does not contact the
public internet.

Follow the sequence:

1. `sqlite.connect(":memory:")` creates a temporary database.
2. `tcp_listen(0, "127.0.0.1")` asks the operating system for an available
   local port.
3. `local_address` returns the chosen port; the client needs it to connect.
4. `aio.spawn(serve(...))` starts a task waiting for one connection.
5. The client sends an HTTP-shaped request over TCP.
6. The server reads it, inserts one fixed record, queries the row count, and
   writes an HTTP response.
7. The client reads the response to the end and prints its status line.
8. The program queries SQLite again and prints the saved count.

TCP is a byte stream, not a message-delivery system. One read may contain
part of a request or multiple pieces together. This local example deliberately
keeps the request small. A production HTTP server needs a real parser,
timeouts, limits, and correct handling of partial reads.

The response includes `Content-Length` because HTTP clients need to know how
many body bytes to read. The `Connection: close` header tells the client that
the server closes the connection after the response. `tcp_read_all` reads
until that close.

## A persistent SQLite file

An in-memory SQLite database disappears when the process exits. Give
`sqlite.connect` a path to save data in a file:

```blaze
import sqlite

db = sqlite.connect("visits.db")
sqlite.execute(db, "CREATE TABLE IF NOT EXISTS visits (name TEXT NOT NULL)")
sqlite.execute(db, "INSERT INTO visits (name) VALUES ('reader')")
rows = sqlite.query(db, "SELECT name FROM visits")
print(rows[0]["name"])
```

Expected output:

```text
reader
```

The relative path is created in the program's current folder. The table
remains after the process exits, so running this program again adds another
row. Choose an application-specific directory and manage its permissions for
a real application. The book's Native `sqlite` wrapper does not expose a
connection-close function.

## Mini-program: retrieve a local record count

The networking example combines a loopback TCP exchange and an SQLite
record. The server and client are both async functions because accepting,
connecting, reading, and writing may wait. The database work is synchronous,
but it is small and local.

For a network-facing service, do not copy this minimal server as-is. It
accepts one request, trusts a fixed local client, uses a basic substring
check, and has no authentication or robust HTTP parser. Those simplifications
keep the teaching example short; production services require stronger
validation and resource limits.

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

## Common mistakes

**Confusing TCP with HTTP.** TCP carries bytes. The sample writes HTTP
request and response text manually; TCP itself does not understand paths,
headers, or status codes.

**Assuming one read returns a whole request.** TCP can split data. Use a
protocol-aware parser and enforce a maximum request size in real servers.

**Sending secrets over plain HTTP.** The `http_client` module in this
version supports `http://`, not HTTPS. Do not send passwords, tokens, or
private data through it.

**Building SQL from user text.** The wrapper accepts SQL strings and does not
provide parameter binding. Keep queries static; do not concatenate untrusted
input into a statement.

**Expecting `:memory:` data to survive.** Each process gets a temporary
database. Use a file path for data that must persist.

**Forgetting to close a TCP connection.** Close both client and server
connections when finished. Unclosed sockets consume operating-system
resources.

**Using the POSIX `regex` module on another target.** The Native wrapper
depends on the platform's C regex library; it is not a VM or browser WASM
module.

## Try it yourself 2

Create an in-memory table, insert two fixed labels, and print how many rows
were stored.

**Solution program:**

```blaze
import sqlite

db = sqlite.connect(":memory:")
sqlite.execute(db, "CREATE TABLE labels (name TEXT NOT NULL)")
sqlite.execute(db, "INSERT INTO labels (name) VALUES ('north')")
sqlite.execute(db, "INSERT INTO labels (name) VALUES ('south')")
rows = sqlite.query(db, "SELECT COUNT(*) AS total FROM labels")
print(rows[0]["total"])
```

Expected output:

```text
2
```

The count is returned by SQLite as an integer in the first row. The database
exists only for this process.
