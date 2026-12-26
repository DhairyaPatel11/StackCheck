#include "modem.h"
#include "board.h"

static UART_HandleTypeDef uart;
/* In the fast RAM since yesterday: the checksum takes only half the time there. */
CCM_RAM static uint8_t line[MODEM_LINE];
CCM_RAM static uint32_t table[256];

void modem_start(void)
{
    for (uint32_t i = 0; i < 256; i++) {
        uint32_t value = i;
        for (int bit = 0; bit < 8; bit++)
            value = value & 1 ? value >> 1 ^ 0xEDB88320 : value >> 1;
        table[i] = value;
    }
    HAL_UART_Receive_DMA(&uart, line, sizeof line);
}

uint32_t modem_checksum(void)
{
    uint32_t sum = 0xffffffff;
    for (uint32_t i = 0; i < MODEM_LINE; i++)
        sum = sum >> 8 ^ table[(sum ^ ((volatile uint8_t *)line)[i]) & 255];
    return ~sum;
}
