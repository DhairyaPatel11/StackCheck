#include "board.h"
#include "log.h"

static Queue_t levels;
static const char *const names[] = {"idle", "pump on", "pump off", "sensor lost"};

static void log_task(void *argument)
{
    uint8_t state = 0;
    for (uint32_t time = 0;; time++) {
        xQueueReceive(&levels, &state, portMAX_DELAY);
        log_write(time, names[state % 4]);
    }
}

static void pump_task(void *argument)
{
    uint8_t state = 0;
    for (;;) {
        uint32_t level = ADC1->DR;
        state = level > 4000 ? 3 : level > 2000 ? 2 : level > 100 ? 1 : 0;
        GPIOD->DR = state == 1;
        xQueueSend(&levels, &state, 0);
        vTaskDelay(100);
    }
}

int main(void)
{
    xTaskCreate(log_task, "log", 100, 0, 1, 0);
    xTaskCreate(pump_task, "pump", 80, 0, 3, 0);
    vTaskStartScheduler();
    return 0;
}
