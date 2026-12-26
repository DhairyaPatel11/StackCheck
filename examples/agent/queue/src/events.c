#include "events.h"
#include "board.h"

static Queue_t memory;
static uint32_t posted;

void events_post(uint8_t event)
{
    posted++;
    xQueueSend(&memory, &event, 0);
}

uint8_t events_wait(void)
{
    uint8_t event = 0;
    xQueueReceive(&memory, &event, portMAX_DELAY);
    return event;
}
