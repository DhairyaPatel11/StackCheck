#include "board.h"
#include "sensor.h"
#include "serial.h"

static char line[] = "temperature 0000\r\n";

static void measure_task(void *argument)
{
    uint32_t average = 0;
    for (;;) {
        average = (average * 7 + sensor_read()) / 8;
        uint32_t value = average;
        for (int digit = 15; digit > 11; digit--) {
            line[digit] = '0' + value % 10;
            value /= 10;
        }
        serial_send(line, sizeof line - 1);
    }
}

int main(void)
{
    sensor_init();
    serial_init();
    xTaskCreate(measure_task, "measure", 128, 0, 1, 0);
    vTaskStartScheduler();
    return 0;
}
