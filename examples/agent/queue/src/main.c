#include "board.h"
#include "button.h"
#include "events.h"

static volatile uint32_t page;

static void display_task(void *argument)
{
    for (;;) {
        switch (events_wait()) {
        case EVENT_BUTTON:
            page = (page + 1) % 4;
            break;
        case EVENT_TIMEOUT:
            page = 0;
            break;
        default:
            break;
        }
        GPIOD->DR = page << 12;
    }
}

static void clock_task(void *argument)
{
    for (uint32_t seconds = 0;; seconds++) {
        vTaskDelay(1000);
        events_post(seconds % 30 == 29 ? EVENT_TIMEOUT : EVENT_REDRAW);
    }
}

int main(void)
{
    button_init();
    xTaskCreate(display_task, "display", 128, 0, 2, 0);
    xTaskCreate(clock_task, "clock", 128, 0, 1, 0);
    vTaskStartScheduler();
    return 0;
}
