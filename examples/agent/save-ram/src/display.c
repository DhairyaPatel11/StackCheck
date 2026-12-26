#include "display.h"
#include "board.h"

uint16_t history[HISTORY];

void display_task(void *argument)
{
    for (uint32_t at = 0;; at = (at + 1) % HISTORY) {
        history[at] = ADC1->DR;
        uint32_t sum = 0;
        for (uint32_t i = 0; i < HISTORY; i++)
            sum += history[i];
        GPIOD->DR = brightness_table[sum / HISTORY / 8 % 512];
        vTaskDelay(20);
    }
}
