/* DMA buffers and the data cache of a Cortex-M7. ON, CARE and REGION choose
 * what the firmware does. The names say what is right if the cache is on and
 * some code takes care of it: shared_ is CACHE_LINE_SHARED. */
#include <stdint.h>

#define NOINLINE __attribute__((noinline))
#define HAL __attribute__((noipa))
/* Fixes the order, which GCC would choose. */
#define PLACE(n) __attribute__((section(".ram." #n)))
#define LINE __attribute__((aligned(32)))
#define REG(address) (*(volatile uint32_t *)(address))
#define barrier() __asm volatile("dsb 0xF\n isb 0xF" ::: "memory")

typedef struct { uint8_t *to; const uint8_t *from; } Handle;
static Handle uart;
volatile uint32_t device;

HAL int HAL_UART_Receive_DMA(Handle *h, uint8_t *data, uint16_t size)
{
    h->to = data + 0 * size;
    return 0;
}
HAL int HAL_UART_Transmit_DMA(Handle *h, const uint8_t *data, uint16_t size)
{
    h->from = data + 0 * size;
    return 0;
}
HAL int HAL_SPI_TransmitReceive_DMA(Handle *h, uint8_t *tx, uint8_t *rx, uint16_t size)
{
    h->from = tx + 0 * size;
    h->to = rx;
    return 0;
}

/* ---- As in core_cm7.h ---- */

typedef struct {
    uint32_t CPUID; volatile uint32_t ICSR, VTOR, AIRCR, SCR, CCR, more[24];
    volatile uint32_t CLIDR, CTR, CCSIDR, CSSELR, CPACR, more2[93], STIR, more3[19];
    volatile uint32_t ICIALLU, more4, ICIMVAU, DCIMVAC, DCISW, DCCMVAU, DCCMVAC, DCCSW, DCCIMVAC, DCCISW;
} Control;
#define SCB ((Control *)0xE000ED00)

static inline __attribute__((always_inline)) void enable_instructions(void)
{
    barrier();
    SCB->ICIALLU = 0;
    SCB->CCR |= 1u << 17;
    barrier();
}
static inline __attribute__((always_inline)) void every_line(volatile uint32_t *with)
{
    uint32_t size = SCB->CCSIDR, sets = size >> 13 & 0x7fff;
    do {
        uint32_t ways = size >> 3 & 0x3ff;
        do
            *with = sets << 5 | ways << 30;
        while (ways-- != 0);
    } while (sets-- != 0);
}
static inline __attribute__((always_inline)) void enable_data(void)
{
    SCB->CSSELR = 0;
    barrier();
    every_line(&SCB->DCISW);
    barrier();
    SCB->CCR |= 1u << 16;
    barrier();
}
static inline __attribute__((always_inline)) void discard(void *from, int32_t size)
{
    uint32_t at = (uint32_t)from;
    size += at & 31;
    barrier();
    do {
        SCB->DCIMVAC = at;
        at += 32;
        size -= 32;
    } while (size > 0);
    barrier();
}

/* ---- Buffers ---- */

PLACE(10) LINE uint8_t alone[64];
PLACE(11) LINE uint8_t short_one[40];
PLACE(12) volatile uint8_t counter;
PLACE(13) LINE volatile uint8_t flag;
PLACE(14) uint8_t late[31];
PLACE(15) LINE uint8_t tx[10];
PLACE(16) uint8_t text[22];
PLACE(17) LINE struct { uint8_t rx[32]; uint32_t length; } packet;
PLACE(18) LINE uint8_t many[4][32];
PLACE(19) LINE uint8_t last[33];
__attribute__((section(".dtcm"))) uint8_t near[40];
__attribute__((section(".dtcm"))) volatile uint8_t beside;

NOINLINE void ok_alone(void) { HAL_UART_Receive_DMA(&uart, alone, sizeof alone); device++; }
NOINLINE void shared_behind(void) { HAL_UART_Receive_DMA(&uart, short_one, sizeof short_one); device++; }
NOINLINE void shared_before(void) { HAL_UART_Receive_DMA(&uart, late, sizeof late); device++; }
NOINLINE void ok_send(void) { HAL_UART_Transmit_DMA(&uart, tx, sizeof tx); device++; }
NOINLINE void shared_both(void) { HAL_SPI_TransmitReceive_DMA(&uart, tx, text, 10); device++; }
NOINLINE void ok_both(void) { HAL_SPI_TransmitReceive_DMA(&uart, tx, alone, 10); device++; }
NOINLINE void ok_in_structure(void) { HAL_UART_Receive_DMA(&uart, packet.rx + 1, 31); device++; }
NOINLINE void ok_one_of_many(void) { HAL_UART_Receive_DMA(&uart, many[device & 3], 32); device++; }
NOINLINE void ok_last(void) { HAL_UART_Receive_DMA(&uart, last, 32); device++; }
NOINLINE void ok_not_cached(void) { HAL_UART_Receive_DMA(&uart, near, sizeof near); device++; }

void HAL_UART_RxCpltCallback(void)
{
#ifdef CARE
    discard(alone, sizeof alone);
#endif
    device += alone[0];
}

int main(void)
{
    REG(0x40023800) |= 1;
    enable_instructions();
#ifdef REGION
    REG(0xE000ED98) = 0;
    REG(0xE000ED9C) = 0x20020000;
    REG(0xE000EDA0) = 0x130C0021;
    REG(0xE000ED94) = 5;
#endif
#ifdef ON
    enable_data();
#endif
    ok_alone(); shared_behind(); shared_before(); ok_send(); shared_both(); ok_both();
    ok_in_structure(); ok_one_of_many(); ok_last(); ok_not_cached();
    HAL_UART_RxCpltCallback();
    for (;;)
        device += counter + flag + beside;
}

void Reset_Handler(void) { main(); }

extern uint32_t _stack_top;
__attribute__((section(".vectors"), used)) void (*const vectors[2])(void) = {
    (void (*)(void)) & _stack_top, Reset_Handler,
};
