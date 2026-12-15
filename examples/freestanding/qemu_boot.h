#ifndef BLAZE_QEMU_BOOT_H
#define BLAZE_QEMU_BOOT_H

#include <stdint.h>

extern void kernel_main(void);

__attribute__((aligned(4096))) static uint64_t _pml4[512];
__attribute__((aligned(4096))) static uint64_t _pdpt[512];
__attribute__((aligned(4096))) static uint64_t _pd[512];
__attribute__((aligned(16)))   static uint8_t  _boot_stack[16384];

__attribute__((aligned(8), used))
static const uint64_t _gdt64[3] = {
    0x0000000000000000ULL, /* null */
    0x00AF9A000000FFFFULL, /* 64-bit code */
    0x00CF92000000FFFFULL  /* 64-bit data */
};

__attribute__((used))
static const struct __attribute__((packed)) {
    uint16_t limit;
    uint64_t base;
} _gdt64_ptr = {
    sizeof(_gdt64) - 1,
    (uint64_t)(uintptr_t)_gdt64
};

__asm__(
".pushsection .note.Xen, \"a\", @note\n"
".align 4\n"
".long 4\n"
".long 4\n"
".long 18\n"
".asciz \"Xen\"\n"
".align 4\n"
".long _start\n"
".popsection\n"
"\n"
".section .text.boot, \"ax\"\n"
".code32\n"
".global _start\n"
"_start:\n"
"    cli\n"
"    movl $_boot_stack + 16384, %esp\n"
"    movl $_pdpt, %eax\n"
"    orl  $0x3, %eax\n"
"    movl %eax, _pml4\n"
"    movl $_pd, %eax\n"
"    orl  $0x3, %eax\n"
"    movl %eax, _pdpt\n"
"    movl $0x83, _pd\n"
"    movl %cr4, %eax\n"
"    orl  $0x20, %eax\n"
"    movl %eax, %cr4\n"
"    movl $_pml4, %eax\n"
"    movl %eax, %cr3\n"
"    movl $0xC0000080, %ecx\n"
"    rdmsr\n"
"    orl  $0x100, %eax\n"
"    wrmsr\n"
"    movl %cr0, %eax\n"
"    orl  $0x80000000, %eax\n"
"    movl %eax, %cr0\n"
"    lgdt _gdt64_ptr\n"
"    ljmp $0x08, $_start64\n"
"\n"
".code64\n"
"_start64:\n"
"    movw $0x10, %ax\n"
"    movw %ax, %ds\n"
"    movw %ax, %es\n"
"    movw %ax, %ss\n"
"    movq $_boot_stack + 16384, %rsp\n"
"    call kernel_main\n"
"1:  cli\n"
"    hlt\n"
"    jmp 1b\n"
);

#endif
