#include "serial.h"
#include "board.h"

static const char *next;
static uint32_t remaining;

void USART1_IRQHandler(void)
{
    if (remaining > 0) {
        USART1->DR = *next++;
        remaining--;
    } else {
        USART1->CR &= ~(1u << 7);
    }
}

void serial_init(void)
{
    USART1->CR = 1u << 13 | 1u << 3;
    HAL_NVIC_SetPriority(USART1_IRQn, 7, 0);
    HAL_NVIC_EnableIRQ(USART1_IRQn);
}

void serial_send(const char *text, uint32_t length)
{
    /* The text before must be out first. */
    while (remaining > 0) {
    }
    next = text;
    remaining = length;
    USART1->CR |= 1u << 7;
}
