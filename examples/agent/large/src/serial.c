#include "serial.h"
#include "board.h"
#include "commands.h"

/* A command is a number, an argument of 4 bytes, and the sum of all of them. */
static uint8_t frame[6];
static uint32_t length;
static uint32_t errors;

static void frame_done(void)
{
    uint8_t sum = 0;
    uint32_t argument = 0;
    for (uint32_t i = 0; i < 5; i++)
        sum += frame[i];
    if (sum != frame[5]) {
        errors++;
        return;
    }
    for (uint32_t i = 1; i < 5; i++)
        argument = argument << 8 | frame[i];
    commands_run(frame[0], argument);
}

void USART1_IRQHandler(void)
{
    frame[length++] = (uint8_t)USART1->DR;
    if (length == sizeof frame) {
        length = 0;
        frame_done();
    }
}

uint32_t serial_errors(void)
{
    return errors;
}

void serial_init(void)
{
    USART1->CR = 0x202C;
    HAL_NVIC_SetPriority(USART1_IRQn, 6, 0);
    HAL_NVIC_EnableIRQ(USART1_IRQn);
}
