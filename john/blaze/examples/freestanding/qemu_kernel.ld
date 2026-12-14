ENTRY(_start)

SECTIONS {
    . = 0x100000;

    .note.Xen : ALIGN(4) {
        KEEP(*(.note.Xen))
    }

    .text : ALIGN(4096) {
        KEEP(*(.text.boot))
        *(.text*)
    }

    .rodata : ALIGN(4096) {
        *(.rodata*)
    }

    .data : ALIGN(4096) {
        *(.data*)
    }

    .bss : ALIGN(4096) {
        *(COMMON)
        *(.bss*)
    }
}
