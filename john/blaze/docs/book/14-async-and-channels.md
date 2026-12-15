# 14. Async and channels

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

The main example is also a small producer-consumer program. Save it as
`pipeline.bl` and run `blaze run pipeline.bl`. Its channel can hold the four
messages, so the producer can send without waiting for the consumer. If you
reduce the capacity to one, sends and receives must take turns as the
channel fills and empties.

The consumer returns its total. The outer `print` displays that returned
value; the tasks themselves do not print intermediate values. This separation
keeps output deterministic even when tasks take turns.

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

## Try it yourself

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
