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

Expected build result:

```text
RP2040 UF2 firmware image created successfully.
```

The return value is the firmware's exit/status result, not terminal output.
