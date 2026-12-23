/* Three tasks. The stack of logger_task looks large enough, but is not. */
#include "rtos.h"

volatile uint8_t port;
volatile float level;

/* 200 bytes of buffer in a stack of 256 bytes: that fits until the task is
 * interrupted, because its registers are then saved on the same stack. */
static void logger_task(void *argument)
{
    volatile uint8_t line[200];
    for (;;) {
        line[port % sizeof line] = port;
        port = line[0];
    }
}

/* Uses floating point, so an interrupt saves many more registers. */
static void filter_task(void *argument)
{
    for (;;)
        level = level * 0.9f + 0.1f;
}

static void control_task(void *argument)
{
    for (;;)
        port++;
}

/* Projects often have a function like this one. */
__attribute__((noinline)) static void start(TaskFunction_t code, uint16_t depth)
{
    port++;
    xTaskCreate(code, "task", depth, 0, 1, 0);
}

static const osThreadAttr_t control_attributes = {
    .name = "control",
    .stack_size = 128 * 4,
    .priority = 24,
};

void Reset_Handler(void)
{
    /* Switches the FPU on. */
    *(volatile uint32_t *)0xe000ed88 |= 0xf << 20;
    xTaskCreate(logger_task, "logger", 64, 0, 1, 0);
    start(filter_task, 128);
    osThreadNew(control_task, 0, &control_attributes);
    for (;;)
        ;
}
