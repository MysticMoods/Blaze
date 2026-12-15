# 14. Async and channels

![Producer and consumer tasks exchange messages through a bounded channel under a cooperative event loop.](assets/ch14-aio-channels.svg)

## Taking turns instead of waiting alone

Imagine two people sharing one desk. If one must wait for a reply, the other
can use the desk meanwhile. Asynchronous functions use this same idea: an
`async def` can pause with `await`, letting the event loop run another ready
task. This is cooperative concurrency; a task that never awaits keeps the
loop busy.

A channel is a message tray. One task sends a value and another receives it.
The following producer sends three numbers and a stop marker; the consumer
adds the numbers until it sees the marker.

```blaze
import aio

async def producer(channel) {
    for number in [3, 5, 7] {
        await aio.chan_send(channel, number)
    }
    await aio.chan_send(channel, -1)
}

async def consumer(channel) {
    total = 0
    while true {
        number = await aio.chan_recv(channel)
        if number == -1 {
            break
        }
        total += number
    }
    return total
}

async def main() {
    channel = aio.channel(4)
    sending = aio.spawn(producer(channel))
    receiving = aio.spawn(consumer(channel))
    await sending
    return await receiving
}

print(aio.run(main()))
```

Expected output:

```text
15
```

`aio.run` starts the event loop and waits for `main`. `aio.spawn` schedules each
coroutine as a task. Both tasks yield while sending or receiving; `await
sending` waits for the producer to finish, and awaiting the consumer returns
the sum. The channel capacity of four is enough for the three values plus the
stop marker.

## Follow the tasks one step at a time

The program has four important pieces:

1. `aio.channel(4)` creates a message channel with room for four queued
   values.
2. `aio.spawn(producer(channel))` creates a task that will run the producer
   coroutine.
3. `aio.spawn(consumer(channel))` creates the receiving task.
4. `aio.run(main())` starts the event loop and returns the value from `main`.

The event loop is a coordinator, not a second CPU core. It lets another task
run when the current task reaches an operation that must wait. In this
program, sending to a full channel or receiving from an empty channel can
make a task wait.

The consumer's `total` changes in a predictable trace:

| Message received | Action | Total |
|---:|---|---:|
| 3 | Add 3 | 3 |
| 5 | Add 5 | 8 |
| 7 | Add 7 | 15 |
| -1 | Stop; do not add sentinel | 15 |

`-1` is a sentinel: an ordinary value chosen to mean “there are no more
items.” In a real application, use a representation that cannot be confused
with valid data, such as a tagged message or a separate completion signal.

## Coroutine, task, and channel

An `async def` call creates a coroutine. It does not immediately run the
function body. `await` lets the current coroutine wait for a result. A task
is a coroutine scheduled by `aio.spawn`; a channel moves values between
coroutines.

```blaze
async def calculate() {
    return 6 * 7
}

async def main() {
    answer = await calculate()
    return answer
}
```

`calculate()` creates a coroutine. `await calculate()` waits for its result.
`aio.run(main())` is the outermost driver that starts and completes the async
program.

## Mini-program: a bounded message pipeline

This second program sends one greeting through a bounded channel. Save it as
`greeting.bl` and run it with `blaze run greeting.bl`:

```blaze
import aio

async def send_greeting(channel) {
    await aio.chan_send(channel, "hello")
}

async def receive_greeting(channel) {
    message = await aio.chan_recv(channel)
    return "received: " + message
}

async def main() {
    channel = aio.channel(1)
    receiver = aio.spawn(receive_greeting(channel))
    await send_greeting(channel)
    return await receiver
}

print(aio.run(main()))
```

Expected output:

```text
received: hello
```

The channel has room for one message. The receiver task may wait before the
sender runs, or the message may wait before the receiver runs; either way,
the `await` operations let the event loop make progress. `main` returns the
receiver's result, and the final `print` displays it.

## Common mistakes

**Calling an async function but never awaiting it.** `worker()` creates a
coroutine; it does not run to completion by itself. Await it from another
coroutine or schedule it with `aio.spawn`.

**Using `await` at top level.** Await belongs inside an `async def`. Put
startup logic in an async `main` and pass `main()` to `aio.run`.

**Blocking the event loop with a long CPU loop.** Cooperative tasks only hand
over control at await points. A loop that does lots of work without awaiting
can starve other tasks. Break the work into chunks or use a thread for
CPU-heavy work.

**Choosing a channel capacity too small for the schedule.** A producer that
fills a channel may wait until a receiver consumes an item. Make sure a
consumer is scheduled and that task dependencies do not form a deadlock.

**Using an ordinary value as an ambiguous sentinel.** If `-1` is valid input,
the consumer cannot know whether it is data or a stop signal. Choose a
separate message shape or define a value outside the data domain.

**Assuming tasks run simultaneously.** Blaze's `aio` loop is cooperative and
single-threaded. It handles waiting efficiently but does not execute two
instructions at once on separate CPU cores.

## Try it yourself 1

Change the producer's numbers to 2, 4, and 6. Keep the sentinel at `-1`.

**Solution program:**

```blaze
import aio

async def producer(channel) {
    for number in [2, 4, 6] {
        await aio.chan_send(channel, number)
    }
    await aio.chan_send(channel, -1)
}

async def consumer(channel) {
    total = 0
    while true {
        number = await aio.chan_recv(channel)
        if number == -1 {
            return total
        }
        total += number
    }
}

async def main() {
    channel = aio.channel(4)
    sending = aio.spawn(producer(channel))
    receiving = aio.spawn(consumer(channel))
    await sending
    return await receiving
}

print(aio.run(main()))
```

Expected output:

```text
12
```

The receiver returns as soon as the sentinel arrives; the main task still
awaits the sender so that task has completed cleanly too.

## Try it yourself 2

Change the consumer so it counts how many numbers arrived instead of adding
them.

**Solution program:**

```blaze
import aio

async def producer(channel) {
    for number in [4, 8, 12] {
        await aio.chan_send(channel, number)
    }
    await aio.chan_send(channel, -1)
}

async def consumer(channel) {
    count = 0
    while true {
        number = await aio.chan_recv(channel)
        if number == -1 {
            return count
        }
        count += 1
    }
}

async def main() {
    channel = aio.channel(4)
    sending = aio.spawn(producer(channel))
    receiving = aio.spawn(consumer(channel))
    await sending
    return await receiving
}

print(aio.run(main()))
```

Expected output:

```text
3
```

The consumer increments its counter once for each ordinary number. It returns
the count when it receives the sentinel.
