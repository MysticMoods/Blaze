# 18. Bare-metal RP2040

## Give instructions directly to a tiny board

A Raspberry Pi Pico's RP2040 microcontroller can run Blaze firmware without a
desktop operating system. In bare-metal work, the program addresses hardware
registers directly. A pointer is an address; a volatile read or write tells the
compiler that the value belongs to hardware and may change outside the
program's normal control.

`# @freestanding` selects the small, no-hosted-heap subset. A packed struct is
laid out without padding between fields, which is useful when bytes must match
a hardware or network format exactly.

<!-- test: rp2040 -->
```blaze
# @freestanding
@packed
struct PacketHeader {
    marker: u16
    size: u32
}

def main() -> i32 {
    header: PacketHeader = PacketHeader(0xBEEF, 16)
    return header.size as i32
}
```

The RP2040 build succeeds and writes a firmware image. `@packed` makes the
field layout match the declared order without compiler-inserted alignment
padding. The returned size is not printed: firmware has no command-line
terminal.

Here is the same target writing the Pico's onboard LED control registers:

<!-- test: rp2040 -->
```blaze
# @freestanding
const RESETS_CLR: *mut u32 = 0x4000F000 as *mut u32
const RESETS_DONE: *u32 = 0x4000C008 as *u32
const PADS_GPIO25: *mut u32 = 0x4001C068 as *mut u32
const GPIO25_CTRL: *mut u32 = 0x400140CC as *mut u32
const SIO_GPIO_OE_SET: *mut u32 = 0xD0000024 as *mut u32
const SIO_GPIO_OUT_SET: *mut u32 = 0xD0000014 as *mut u32
const SIO_GPIO_OUT_CLR: *mut u32 = 0xD0000018 as *mut u32
const LED_BIT: u32 = 1 << 25

def delay(cycles: u32) -> nil {
    i: u32 = 0
    while i < cycles {
        i = i + 1
    }
}

def main() -> i32 {
    unsafe {
        volatile_write(RESETS_CLR, 0x120)
        while (volatile_read(RESETS_DONE) & 0x120) != 0x120 {
        }
        volatile_write(PADS_GPIO25, 0x56)
        volatile_write(GPIO25_CTRL, 5)
        volatile_write(SIO_GPIO_OE_SET, LED_BIT)
        while true {
            volatile_write(SIO_GPIO_OUT_SET, LED_BIT)
            delay(400000)
            volatile_write(SIO_GPIO_OUT_CLR, LED_BIT)
            delay(400000)
        }
    }
    return 0
}
```

Building with `blaze build --target rp2040 pico.bl` produces a `.uf2` firmware
image using Blaze's native RP2040 backend when the program does not use C
interop. Copy the UF2 to a Pico in BOOTSEL mode to flash it; the onboard LED
then blinks. The firmware runs forever, so reset or unplug the board to stop
it. Check the board's pinout and register map before changing an address.

## Try it yourself

Build the first example, then change `PacketHeader.size` from 16 to 32. The
firmware will still compile; its returned value changes, but it does not print.
Save it as `packet_header.bl` and run
`blaze build --target rp2040 packet_header.bl`.

**Solution program:**

<!-- test: rp2040 -->
```blaze
# @freestanding
@packed
struct PacketHeader {
    marker: u16
    size: u32
}

def main() -> i32 {
    header: PacketHeader = PacketHeader(0xBEEF, 32)
    return header.size as i32
}
```

The compiler prints a message like this (the output path depends on where
you saved the source):

```text
Wrote /path/to/packet_header.uf2 (1536 bytes, native RP2040 Thumb-1)
```

The return value is the firmware's exit/status result, not terminal output.

## Follow the hardware setup

The onboard LED is connected to GPIO pin 25 on the classic Raspberry Pi Pico.
The program configures several hardware blocks before toggling the output:

1. `RESETS_CLR` releases the reset for the GPIO and pads blocks.
2. `RESETS_DONE` is read until those blocks report that they are ready.
3. `PADS_GPIO25` configures the electrical pad for the pin.
4. `GPIO25_CTRL` selects the SIO (single-cycle I/O) function.
5. `SIO_GPIO_OE_SET` marks pin 25 as an output.
6. `SIO_GPIO_OUT_SET` drives the output high; `SIO_GPIO_OUT_CLR` drives it
   low.
7. `delay` runs a simple busy loop between changes.

The `LED_BIT` value has only bit 25 set. Writing it to an output set/clear
register changes that GPIO without altering other output pins.

The addresses are memory-mapped hardware registers, not ordinary RAM. Their
meanings come from the RP2040 datasheet. The program must use
`volatile_read`/`volatile_write` inside `unsafe` because the compiler cannot
prove that a hardware register address is valid or that hardware will not
change its value.

## What freestanding means

`# @freestanding` tells the compiler to check a program against a
no-hosted-runtime environment. There is no operating system to provide files,
network connections, or a terminal, and this subset does not offer dynamic
lists, dictionaries, or strings. Favor fixed-size values, integer
arithmetic, and small functions.

`@packed` is about layout, not speed or safety. It tells Blaze not to add
padding between fields. Use it when the byte layout must match a documented
format; do not apply it to every struct by habit.

## Build and flash carefully

The RP2040 build produces a UF2 firmware image. Copy that image to the Pico
only after checking the board and target. To enter BOOTSEL mode, hold the
board's BOOTSEL button while connecting USB; the device then appears as a
mass-storage drive. Copy the UF2 file to that drive and let the board reboot.

The LED program has no natural stop condition. Reset or disconnect the
board to stop it. The computer cannot validate the LED's electrical
connection, board revision, or external circuitry; inspect the hardware
before powering a modified circuit.

## Mini-program: packed packet header

The `PacketHeader` example is useful when firmware reads a binary packet. It
holds a marker and a byte count in a fixed order. A packed layout removes
padding so the fields occupy the expected byte sequence.

The program's `main` returns the size field, but firmware does not print this
return value. A host test or a later communication routine would need to
observe it. The example is intentionally separate from the LED loop so the
layout lesson can be built without touching hardware registers.

## Common mistakes

**Using an address from the wrong board.** Similar boards can wire pins
differently. Confirm the model and datasheet before using a register address.

**Reading a register like an ordinary variable.** Hardware changes outside
the program. Use volatile operations so the compiler performs each access.

**Putting register access outside `unsafe`.** Raw hardware access cannot be
proven valid by the compiler. Keep the volatile operation inside a small
`unsafe { ... }` block.

**Allocating a dynamic list in freestanding code.** There is no hosted heap
in this subset. Use fixed-size fields and arrays with known sizes.

**Assuming a packed struct validates a packet.** Packing controls field
layout only. Check that the input bytes are present and that the values make
sense before using them.

**Treating a build as a hardware test.** A successful RP2040 build verifies
the source and image format; it cannot prove that the correct board is
connected or that the LED actually lights.

## Try it yourself 2

Change the packed packet marker to `0xCAFE` and build it for RP2040.
Save it as `packet_header.bl` and run `blaze build --target rp2040 packet_header.bl`.

**Solution program:**

<!-- test: rp2040 -->
```blaze
# @freestanding
@packed
struct PacketHeader {
    marker: u16
    size: u32
}

def main() -> i32 {
    header: PacketHeader = PacketHeader(0xCAFE, 16)
    return header.size as i32
}
```

The compiler prints a message like this (the output path depends on where
you saved the source):

```text
Wrote /path/to/packet_header.uf2 (1536 bytes, native RP2040 Thumb-1)
```

The returned status remains 16; the marker changes to `0xCAFE`. A firmware
image build does not execute the program on the physical Pico.
