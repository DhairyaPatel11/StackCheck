/* Serial interrupts of an STM32. If a byte comes before the last one was read,
 * a flag keeps the interrupt active until it is cleared. The name of each
 * handler says what `stackcheck interrupts` must answer.
 *
 * With NEW, the registers are those of the F0, F3, F7, G0, G4, H7 and L4. */
typedef __UINT32_TYPE__ uint32_t; /* stdint.h would bring its folder into the ELF */
typedef __UINT8_TYPE__ uint8_t;
#define NOINLINE __attribute__((noipa))

#ifdef NEW
typedef struct { volatile uint32_t CR1, CR2, CR3, BRR, GTPR, RTOR, RQR, ISR, ICR, RDR, TDR; } Port;
#define DATA RDR
#define STATUS ISR
#define SEND TDR
#else
typedef struct { volatile uint32_t SR, DR, BRR, CR1, CR2, CR3; } Port;
#define DATA DR
#define STATUS SR
#define SEND DR
#endif
#define USART1 ((Port *)0x40011000)
#define USART2 ((Port *)0x40004400)
#define USART3 ((Port *)0x40004800)
#define UART4 ((Port *)0x40004C00)
#define UART5 ((Port *)0x40005000)
#define USART6 ((Port *)0x40011400)
#define UART7 ((Port *)0x40007800)
#define UART8 ((Port *)0x40007C00)
#define RXNE (1u << 5)
#define ORE (1u << 3)

static volatile uint8_t received[16];
static volatile uint32_t count;
static void (*volatile when_received)(uint8_t);

static inline void keep(uint32_t byte) { received[count++ & 15] = (uint8_t)byte; }

/* ---- Wrong: nothing clears the flag. ---- */
void bad_data_only(void) { keep(USART1->DATA); }
NOINLINE static uint32_t take(void) { return USART2->DATA; }
void bad_in_a_function(void) { keep(take()); }

/* ---- Right ---- */
#ifdef NEW
void ok_clears(void)
{
    if (USART3->ISR & ORE)
        USART3->ICR = ORE;
    if (USART3->ISR & RXNE)
        keep(USART3->RDR);
}
NOINLINE static void clear(void) { UART4->ICR = 0x1F; }
void ok_in_a_function(void) { clear(); keep(UART4->RDR); }
#else
void ok_clears(void)
{
    if (USART3->SR & RXNE)
        keep(USART3->DR);
}
NOINLINE static uint32_t status(void) { return UART4->SR; }
void ok_in_a_function(void) { if (status() & RXNE) keep(UART4->DR); }
#endif
void ok_sends(void) { UART5->SEND = received[count++ & 15]; }
/* A timer reads what came in the meantime. The flag does not start this one. */
void ok_timer(void) { keep(USART1->DATA); }

/* In the F1, USART1 is at another address, and here are the pins of port C. */
void ok_pins(void)
{
    if (((Port *)0x40013800)->STATUS & RXNE)
        keep(((Port *)0x40013800)->DATA);
    ((Port *)0x40011000)->DATA &= ~15u;
}

/* ---- Perhaps right ---- */
void note_control(void)
{
    keep(USART6->DATA);
    if (count == 16)
        USART6->CR1 &= ~RXNE;
}
void note_calls(void)
{
    uint32_t byte = UART7->DATA;
    when_received((uint8_t)byte);
}
NOINLINE static void look(Port *port) { if (port->STATUS & ORE) count = 0; }
void note_gives_port(void) { look(UART8); keep(UART8->DATA); }

#ifdef NEW
/* These are at other addresses, as in the F0 and L4. */
#define OTHER1 ((Port *)0x40013800)
#define LPUART1 ((Port *)0x40008000)
/* Looks at the flag, and clears another one. */
void bad_wrong_flag(void)
{
    if (LPUART1->ISR & ORE)
        count = 0;
    LPUART1->ICR = 1u << 4;
    keep(LPUART1->RDR);
}
void ok_switched_off(void) { keep(OTHER1->RDR); }
void bad_at_other_address(void) { keep(OTHER1->RDR); }
#endif

int main(void)
{
    USART1->BRR = 139;
    USART1->CR1 = 0x202C;
#ifdef NEW
    LPUART1->CR3 = 1u << 6;
#ifndef SMALL
    OTHER1->CR3 = 1u << 12;
#endif
#endif
    when_received = *(void (*volatile *)(uint8_t))0x20000F00;
    for (;;)
        __asm volatile("wfi");
}

extern uint32_t _stack_top;
void Reset_Handler(void) { main(); for (;;) ; }
void Default_Handler(void) { for (;;) ; }

typedef void (*Handler)(void);
__attribute__((section(".vectors"), used)) const Handler vectors[] = {
    [0] = (Handler)&_stack_top,
    [1] = Reset_Handler,
    [2 ... 3] = Default_Handler,
    [11] = Default_Handler,
#ifdef SMALL
    /* The numbers of the F0 and G0 */
    [14 ... 42] = Default_Handler,
    [16 + 27] = bad_at_other_address,
    [16 + 28] = bad_in_a_function,
    [16 + 29] = ok_clears,
#else
    [14 ... 43] = Default_Handler,
    [16 + 28] = ok_timer,
    [45 ... 52] = Default_Handler,
#if defined(NEW) && defined(OFF)
    [16 + 37] = ok_switched_off,
#elif defined(PINS)
    [16 + 37] = ok_pins,
#else
    [16 + 37] = bad_data_only,
#endif
    [16 + 38] = bad_in_a_function,
    [16 + 39] = ok_clears,
    [56 ... 67] = Default_Handler,
    [16 + 52] = ok_in_a_function,
    [16 + 53] = ok_sends,
#ifdef NEW
    [70 ... 85] = Default_Handler,
    [16 + 70] = bad_wrong_flag,
#else
    [70 ... 86] = Default_Handler,
#endif
    [16 + 71] = note_control,
    [88 ... 97] = Default_Handler,
    [16 + 82] = note_calls,
    [16 + 83] = note_gives_port,
#endif
};
