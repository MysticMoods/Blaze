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
