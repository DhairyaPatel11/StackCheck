#include "events.h"
#include "board.h"

static Queue_t memory;

void events_post(uint8_t event)
{
    xQueueSend(&memory, &event, portMAX_DELAY);
}

void events_post_from_isr(uint8_t event)
{
    int woken = 0;
    xQueueSendFromISR(&memory, &event, &woken);
    portYIELD_FROM_ISR(woken);
}

uint8_t events_wait(void)
{
    uint8_t event = 0;
    xQueueReceive(&memory, &event, portMAX_DELAY);
    return event;
}
