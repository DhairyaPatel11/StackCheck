#include "board.h"
#include "command.h"
#include "display.h"

#define DISPLAY_STACK 512
#define COMMAND_STACK 768
#define BLINK_STACK 256

static StackType_t display_stack[DISPLAY_STACK];
static StackType_t command_stack[COMMAND_STACK];
static StackType_t blink_stack[BLINK_STACK];
static StaticTask_t display_memory, command_memory, blink_memory;

static void blink_task(void *argument)
{
    for (;;) {
        GPIOD->SR ^= 1;
        vTaskDelay(500);
    }
}

int main(void)
{
    xTaskCreateStatic(display_task, "display", DISPLAY_STACK, 0, 2, display_stack, &display_memory);
    xTaskCreateStatic(command_task, "command", COMMAND_STACK, 0, 1, command_stack, &command_memory);
    xTaskCreateStatic(blink_task, "blink", BLINK_STACK, 0, 1, blink_stack, &blink_memory);
    vTaskStartScheduler();
    return 0;
}
