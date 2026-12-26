/* An STM32F746: 64 KB of DTCM RAM, which has no cache, then the other RAM. */
ENTRY(Reset_Handler)
MEMORY
{
    FLASH (rx)  : ORIGIN = 0x08000000, LENGTH = 1024K
    DTCM  (rw)  : ORIGIN = 0x20000000, LENGTH = 64K
    RAM   (rwx) : ORIGIN = 0x20020000, LENGTH = 192K
}
_stack_top = ORIGIN(DTCM) + LENGTH(DTCM);
SECTIONS
{
    .text : { KEEP(*(.vectors)) *(.text*) *(.rodata*) } > FLASH
    .dtcm (NOLOAD) : { *(.dtcm*) *(.data*) *(.bss*) *(COMMON) } > DTCM
    .ram (NOLOAD) : { *(SORT(.ram.*)) } > RAM
}
