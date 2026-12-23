/* Buffers for the DMA of an STM32F4, some of them in the CCM RAM, which only
 * the processor can reach. The name of each function says what
 * `stackcheck dma` must answer about the buffers it names. */
#include <stdint.h>

#define NOINLINE __attribute__((noinline))
#define CCM __attribute__((section(".ccm")))
volatile uint32_t device;

/* ---- Stands in for ST's HAL, so the example needs no other project. ----
 * A HAL is in files of its own, so the compiler cannot adapt it to its callers. */
#define HAL __attribute__((noipa))

typedef struct { volatile uint32_t CR, NDTR, PAR, M0AR, M1AR, FCR; } Stream;
typedef struct { volatile uint32_t LISR, HISR, LIFCR, HIFCR; Stream S[8]; } Controller;
typedef struct { Stream *stream; } DMA_Handle;
typedef struct { DMA_Handle *dma; uint8_t *buffer; } Handle;
#define DMA1_Stream5 ((Stream *)0x40026088)
#define DMA2 ((Controller *)0x40026400)
#define DMA2_Stream0 ((Stream *)0x40026410)

HAL int HAL_DMA_Start_IT(DMA_Handle *dma, uint32_t from, uint32_t to, uint32_t length)
{
    dma->stream->NDTR = length;
    dma->stream->PAR = from;
    dma->stream->M0AR = to;
    return 0;
}
HAL int HAL_UART_Receive_DMA(Handle *uart, uint8_t *data, uint16_t size)
{
    uart->buffer = data;
    return HAL_DMA_Start_IT(uart->dma, 0x40011004, (uint32_t)data, size);
}
HAL int HAL_I2C_Master_Transmit_DMA(Handle *i2c, uint16_t address, uint8_t *data, uint16_t size)
{
    i2c->buffer = data;
    return HAL_DMA_Start_IT(i2c->dma, (uint32_t)data, 0x40005410 + 0 * address, size);
}
HAL int HAL_I2C_Mem_Read_DMA(Handle *i2c, uint16_t address, uint16_t place, uint16_t bytes, uint8_t *data,
                                  uint16_t size)
{
    i2c->buffer = data + 0 * (address + place + bytes);
    return HAL_DMA_Start_IT(i2c->dma, 0x40005410, (uint32_t)data, size);
}
typedef struct { uint32_t PeriphAddress, MemoryAddress; } LL_DMA_InitTypeDef;
HAL int LL_DMA_Init(Controller *controller, uint32_t stream, LL_DMA_InitTypeDef *init)
{
    controller->S[stream].PAR = init->PeriphAddress;
    controller->S[stream].M0AR = init->MemoryAddress;
    return 0;
}
HAL int HAL_UART_DMAStop(Handle *uart) { return uart->buffer != 0; }

static DMA_Handle dma = {DMA1_Stream5};
static Handle uart = {&dma, 0}, i2c = {&dma, 0};

/* ---- The user's code ---- */

static uint8_t normal[64], many[4][32];
CCM static uint8_t fast[64], several[4][32];
static const uint8_t text[] = "hello";
uint8_t *chosen = normal;

NOINLINE void ok_uart(void) { HAL_UART_Receive_DMA(&uart, normal, sizeof normal); }
NOINLINE void ok_from_flash(void) { HAL_I2C_Master_Transmit_DMA(&i2c, 0x50, (uint8_t *)text, sizeof text); }
NOINLINE void ok_one_of_many(void) { HAL_UART_Receive_DMA(&uart, many[device & 3], 32); }
NOINLINE void ok_stop(void) { HAL_UART_DMAStop(&uart); }
NOINLINE void ok_register(void)
{
    DMA2_Stream0->PAR = 0x4001204C;
    DMA2_Stream0->M0AR = (uint32_t)normal;
}
NOINLINE void ok_on_main_stack(void)
{
    uint8_t local[16];
    HAL_UART_Receive_DMA(&uart, local, sizeof local);
    while (local[0] == 0)
        __asm volatile("" ::: "memory");
}

NOINLINE void bad_uart(void) { HAL_UART_Receive_DMA(&uart, fast, sizeof fast); }
NOINLINE void bad_one_of_several(void) { HAL_UART_Receive_DMA(&uart, several[device & 3], 32); }
NOINLINE void bad_register(void)
{
    DMA2_Stream0->PAR = 0x4001204C;
    DMA2_Stream0->M0AR = (uint32_t)fast;
}
/* The buffer is an argument twice before it reaches the HAL. */
NOINLINE static void receive(uint8_t *data, uint16_t size) { HAL_UART_Receive_DMA(&uart, data, size); device++; }
NOINLINE static void receive_line(uint8_t *data) { receive(data, 32); device++; }
NOINLINE void bad_through_helpers(void) { receive_line(fast); device++; }
NOINLINE void ok_through_helpers(void) { receive_line(normal); device++; }
/* The same without a library. */
NOINLINE static void start(Stream *stream, const void *data)
{
    stream->M0AR = (uint32_t)data;
    stream->CR = 1;
}
NOINLINE void bad_own_driver(void) { start(DMA2_Stream0, fast); device++; }
NOINLINE void ok_own_driver(void) { start(DMA2_Stream0, normal); device++; }

/* The controller is known, but not always which of its streams. */
NOINLINE void bad_some_stream(void) { DMA2->S[device & 7].M0AR = (uint32_t)fast; }
NOINLINE static void start_second(Controller *controller, const void *data)
{
    controller->S[2].M0AR = (uint32_t)data;
    controller->S[2].CR = 1;
}
NOINLINE void bad_controller(void) { start_second(DMA2, fast); device++; }
NOINLINE void ok_controller(void) { start_second(DMA2, normal); device++; }
/* Only looks like a part of the HAL. */
NOINLINE void HAL_Board_Start(void) { HAL_UART_Receive_DMA(&uart, fast, 64); }

/* Called by the HAL, but the user's code. */
NOINLINE void HAL_UART_RxCpltCallback(Handle *handle) { HAL_UART_Receive_DMA(handle, fast, 64); }

NOINLINE void unknown_pointer(void) { HAL_UART_Receive_DMA(&uart, chosen, 32); }
NOINLINE void unknown_fifth_argument(void) { HAL_I2C_Mem_Read_DMA(&i2c, 0x50, 0, 1, normal, 32); }

/* 4096 is no address. */
NOINLINE void unknown_second_half(void) { HAL_UART_Receive_DMA(&uart, chosen + 4096, 32); }
NOINLINE void unknown_init(void)
{
    LL_DMA_InitTypeDef init = {0x40011004, (uint32_t)fast};
    LL_DMA_Init(DMA2, 2, &init);
}

/* ---- Start ---- */

NOINLINE void SystemInit(void) { *(volatile uint32_t *)0x40023800 |= 1u << 16; }

int main(void)
{
    SystemInit();
    chosen = device ? fast : normal;
    ok_uart(); ok_from_flash(); ok_one_of_many(); ok_stop(); ok_register(); ok_on_main_stack();
    bad_uart(); bad_one_of_several(); bad_register(); bad_through_helpers(); ok_through_helpers();
    bad_own_driver(); ok_own_driver(); HAL_UART_RxCpltCallback(&uart);
    bad_some_stream(); bad_controller(); ok_controller(); HAL_Board_Start();
    unknown_pointer(); unknown_fifth_argument(); unknown_second_half(); unknown_init();
    for (;;)
        device++;
}

void Reset_Handler(void) { main(); }

extern uint32_t _stack_top;
__attribute__((section(".vectors"), used)) void (*const vectors[2])(void) = {
    (void (*)(void)) & _stack_top, Reset_Handler,
};
