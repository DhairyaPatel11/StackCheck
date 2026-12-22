/* Stands in for the kernel, so the example needs no other project. */
#include "rtos.h"

volatile uintptr_t created[4];

int xTaskCreate(TaskFunction_t code, const char *name, uint16_t depth,
                void *argument, uint32_t priority, void **handle)
{
    created[0] = (uintptr_t)code;
    created[1] = depth;
    return 1;
}

void *osThreadNew(TaskFunction_t code, void *argument, const osThreadAttr_t *attributes)
{
    created[2] = (uintptr_t)code;
    created[3] = attributes->stack_size;
    return 0;
}
