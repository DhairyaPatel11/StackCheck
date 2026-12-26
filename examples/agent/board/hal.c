/* Stands in for ST's HAL. */
#include "board.h"
#define HAL __attribute__((noipa))

typedef struct { volatile uint32_t CR, NDTR, PAR, M0AR; } Stream;

HAL void HAL_NVIC_SetPriority(int interrupt, uint32_t level, uint32_t sub)
{
    uint32_t group = *(volatile uint32_t *)0xE000ED0C >> 8 & 7;
    level = group == 3 ? level : level | sub;
    *(volatile uint8_t *)(0xE000E400 + interrupt) = (uint8_t)(level << 4);
}
HAL void HAL_NVIC_EnableIRQ(int interrupt)
{
    ((volatile uint32_t *)0xE000E100)[interrupt >> 5] = 1u << (interrupt & 31);
}
HAL int HAL_UART_Receive_DMA(UART_HandleTypeDef *uart, uint8_t *data, uint16_t size)
{
    Stream *stream = (Stream *)0x40026440;
    uart->buffer = data;
    stream->NDTR = size;
    stream->PAR = 0x40011004;
    stream->M0AR = (uint32_t)data;
    stream->CR = 1;
    return 0;
}

HAL void HAL_Delay(uint32_t milliseconds)
{
    static volatile uint32_t ticks;
    uint32_t start = ticks;
    while (ticks - start < milliseconds) {
    }
}

/* What GCC calls on its own */
HAL void *memset(void *to, int value, size_t size)
{
    for (volatile uint8_t *byte = to; size; size--)
        *byte++ = value;
    return to;
}
HAL void *memcpy(void *to, const void *from, size_t size)
{
    const uint8_t *next = from;
    for (volatile uint8_t *byte = to; size; size--)
        *byte++ = *next++;
    return to;
}
