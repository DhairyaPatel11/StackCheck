/* A fault handler that prints what `stackcheck crash` reads: the registers and
 * the stack. Copy it into your project, and set RAM_END. It needs a printf that
 * works in an interrupt; one that waits for the UART is best. */

#include <stdint.h>
#include <stdio.h>

/* The first address after the RAM that holds the stacks. Reading further
 * would be another fault. */
#ifndef RAM_END
#define RAM_END 0x20002000u
#endif

/* More words show more calls. */
#ifndef DUMP_WORDS
#define DUMP_WORDS 256u
#endif

#define REGISTER(address) (*(volatile uint32_t *)(address))

/* `saved` is where the processor put its registers. */
__attribute__((used, noreturn)) void print_crash(const uint32_t *saved, uint32_t exc_return)
{
    static const char *const names[8] = {"r0", "r1", "r2", "r3", "r12", "lr", "pc", "xpsr"};

    printf("\nCRASH\nsp = 0x%08lx\n", (unsigned long)(uintptr_t)saved);
    printf("exc_return = 0x%08lx\n", (unsigned long)exc_return);
#if !defined(__ARM_ARCH_6M__) && !defined(__ARM_ARCH_8M_BASE__)
    printf("cfsr = 0x%08lx\n", (unsigned long)REGISTER(0xE000ED28));
    printf("hfsr = 0x%08lx\n", (unsigned long)REGISTER(0xE000ED2C));
    printf("mmfar = 0x%08lx\n", (unsigned long)REGISTER(0xE000ED34));
    printf("bfar = 0x%08lx\n", (unsigned long)REGISTER(0xE000ED38));
#endif
    /* After a stack overflow there may be no RAM here. */
    uintptr_t at = (uintptr_t)saved;
    if (at >= 0x10000000u && at % 4 == 0 && at < RAM_END && RAM_END - at >= 32) {
        for (unsigned i = 0; i < 8; i++)
            printf("%s = 0x%08lx\n", names[i], (unsigned long)saved[i]);
        for (unsigned i = 0; i < DUMP_WORDS && at + 4 * i < RAM_END; i++) {
            if (i % 4 == 0)
                printf("\n%08lx:", (unsigned long)(at + 4 * i));
            printf(" %08lx", (unsigned long)saved[i]);
        }
        printf("\n");
    }
    for (;;) {
    }
}

/* Bit 2 of LR says which stack was in use. */
__attribute__((naked)) void HardFault_Handler(void)
{
    __asm volatile("movs r0, #4\n"
                   "mov  r1, lr\n"
                   "tst  r1, r0\n"
                   "mrs  r0, msp\n"
                   "beq  1f\n"
                   "mrs  r0, psp\n"
                   "1:\n"
                   "bl   print_crash\n");
}
