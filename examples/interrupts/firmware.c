/* Interrupt handlers with mistakes, and correct ones that look like mistakes.
 * The name of each says what `stackcheck interrupts` must answer. */
#include <stdint.h>

#define NOINLINE __attribute__((noinline))
volatile uint32_t device;

/* ---- Stands in for FreeRTOS, so the example needs no other project. ---- */

NOINLINE void vPortEnterCritical(void)
{
#if __ARM_ARCH >= 7
    /* configMAX_SYSCALL_INTERRUPT_PRIORITY is 5 */
    __asm volatile("mov r3, #0x50\n msr basepri, r3" ::: "r3");
#else
    __asm volatile("cpsid i");
#endif
    device++;
}
NOINLINE void vPortExitCritical(void)
{
#if __ARM_ARCH >= 7
    __asm volatile("mov r3, #0\n msr basepri, r3" ::: "r3");
#else
    __asm volatile("cpsie i");
#endif
}
NOINLINE int xQueueGenericSend(uint32_t value)
{
    vPortEnterCritical();
    device = value;
    vPortExitCritical();
    return 1;
}
NOINLINE int xQueueGenericSendFromISR(uint32_t value) { return device = value; }
NOINLINE int xTaskGenericNotify(uint32_t value) { return device = value + 1; }
NOINLINE void vTaskSwitchContext(void) { device += 2; }

/* ---- Priorities, as the functions of STM32 and CMSIS set them ---- */

static inline void __NVIC_SetPriority(int interrupt, uint32_t level)
{
#if __ARM_ARCH >= 7
    if (interrupt >= 0)
        *(volatile uint8_t *)(0xE000E400 + interrupt) = (uint8_t)(level << 4);
    else
        *(volatile uint8_t *)(0xE000ED14 + (interrupt & 15)) = (uint8_t)(level << 4);
#else
    device = level + interrupt;
#endif
}
NOINLINE void HAL_NVIC_SetPriority(int interrupt, uint32_t level, uint32_t sub)
{
    uint32_t group = *(volatile uint32_t *)0xE000ED0C >> 8 & 7;
    __NVIC_SetPriority(interrupt, group == 3 ? level : level | sub);
}
NOINLINE void HAL_NVIC_EnableIRQ(int interrupt)
{
    if (interrupt >= 0)
        ((volatile uint32_t *)0xE000E100)[interrupt >> 5] = 1u << (interrupt & 31);
}
/* A helper, as many projects have. */
NOINLINE static void configure(uint32_t level, int interrupt)
{
    HAL_NVIC_SetPriority(interrupt, level, 0);
    HAL_NVIC_EnableIRQ(interrupt);
}

/* ---- Handlers ---- */

void ok_send(void) { xQueueGenericSendFromISR(1); }
void ok_configured(void) { xQueueGenericSendFromISR(2); }
void ok_urgent_without_kernel(void) { device = 3; }

/* These choose the right function while the firmware runs. */
NOINLINE int osMessageQueuePut(uint32_t value)
{
    uint32_t interrupt;
    __asm volatile("mrs %0, ipsr" : "=r"(interrupt));
    return interrupt ? xQueueGenericSendFromISR(value) : xQueueGenericSend(value);
}
NOINLINE static int in_handler(void)
{
    uint32_t interrupt;
    __asm volatile("mrs %0, ipsr" : "=r"(interrupt));
    return interrupt != 0;
}
void ok_cmsis(void) { osMessageQueuePut(4); }
void ok_asks_helper(void)
{
    if (!in_handler())
        xTaskGenericNotify(5);
    device = 5;
}
/* GCC aligns the stack at the start of such a function. */
__attribute__((interrupt)) void ok_aligned(void)
{
    volatile uint32_t buffer[20];
    buffer[device & 15] = 1;
    device = buffer[3];
}

void urgent_priority(void) { xQueueGenericSendFromISR(6); }
void urgent_not_set(void) { xQueueGenericSendFromISR(7); }
void unknown_priority(void) { xQueueGenericSendFromISR(8); }

NOINLINE static void helper(void) { xQueueGenericSend(9); }
NOINLINE static void other_helper(void) { helper(); device++; }
void task_hidden(void) { other_helper(); device++; }
void task_last(void) { xTaskGenericNotify(10); }
void task_critical(void)
{
    vPortEnterCritical();
    device = 11;
    vPortExitCritical();
}

/* ---- Stands in for the C library and a vendor's code ---- */

static uint32_t heap[64];
NOINLINE void *malloc(unsigned size) { return heap + (device += size) % 32; }
NOINLINE void free(void *memory) { device = (uintptr_t)memory; }
NOINLINE int printf(const char *format, ...)
{
    uint32_t *line = malloc(16);
    line[0] = (uint32_t)format[0];
    free(line);
    return 1;
}
NOINLINE int snprintf(char *text, unsigned size, const char *format, ...)
{
    free(malloc(size));
    return text[0] = format[0];
}
NOINLINE void HAL_Delay(uint32_t ms)
{
    uint32_t start = device;
    while (device - start < ms)
        ;
}
/* These end the firmware, so what they do no longer matters. */
__attribute__((noinline, noreturn)) void __assert_func(const char *file, int line)
{
    printf(file, line);
    for (;;)
        ;
}
__attribute__((noinline, noreturn)) static void give_up(void)
{
    printf("failed");
    for (;;)
        device++;
}

NOINLINE static void store(void) { *(uint32_t *)malloc(8) = device; }
NOINLINE static void other_store(void) { store(); device++; }
void risky_malloc(void) { other_store(); device++; }
void risky_printf(void) { printf("value"); device++; }
void risky_delay(void) { HAL_Delay(2); device++; }
void ok_assert(void)
{
    if (device > 1000)
        __assert_func("firmware.c", 1);
    if (device > 500)
        give_up();
    device++;
}
void ok_formats(void)
{
    char text[8];
    snprintf(text, sizeof text, "x");
    device = text[0];
}

/* Written in a C++ file without extern "C", so the vector table does not know it. */
void lost(void) __asm__("_Z15TIM3_IRQHandlerv");
__attribute__((used)) void lost(void) { device = 20; }

/* ---- Start ---- */

int main(void)
{
    uint32_t loaded = device;
    HAL_NVIC_SetPriority(0, 5, 0);
    configure(7, 1);
    __NVIC_SetPriority(2, 1);
    __NVIC_SetPriority(3, 5);
    __NVIC_SetPriority(4, 6);
    HAL_NVIC_SetPriority(5, 15, 0);
    __NVIC_SetPriority(6, 4);
    /* 7 is forgotten */
    HAL_NVIC_SetPriority(8, loaded, 0);
    __NVIC_SetPriority(9, 5);
    __NVIC_SetPriority(10, 5);
    __NVIC_SetPriority(11, 5);
    configure(7, 20);
    *(volatile uint32_t *)0xE000E100 = 1u << 21 | 1u << 2;
    vTaskSwitchContext();
    for (;;)
        device++;
}

void Reset_Handler(void) { main(); }
void unused_interrupt(void)
{
    for (;;)
        ;
}

extern uint32_t _stack_top;
__attribute__((section(".vectors"), used)) void (*const vectors[16 + 32])(void) = {
    (void (*)(void)) & _stack_top, Reset_Handler,
    [2 ... 6] = unused_interrupt, [11 ... 12] = unused_interrupt,
    [14 ... 47] = unused_interrupt,
    [16] = ok_send, ok_configured, ok_urgent_without_kernel, ok_cmsis, ok_asks_helper,
    ok_aligned, urgent_priority, urgent_not_set, unknown_priority, task_hidden, task_last,
    task_critical, risky_malloc, risky_printf, risky_delay, ok_assert, ok_formats,
};
