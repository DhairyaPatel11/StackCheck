/* Stands in for FreeRTOS. It is never run, only linked and looked at. */
#include "board.h"
#define KERNEL __attribute__((noipa))

static volatile uintptr_t device;

KERNEL void vPortEnterCritical(void)
{
    __asm volatile("mov r3, #0x50\n msr basepri, r3" ::: "r3");
    device++;
}
KERNEL void vPortExitCritical(void)
{
    __asm volatile("mov r3, #0\n msr basepri, r3" ::: "r3");
}
/* Prepares what the task finds in its registers when it starts. */
KERNEL StackType_t *pxPortInitialiseStack(StackType_t *top, TaskFunction_t code, void *argument)
{
    *--top = 0x01000000;
    *--top = (uintptr_t)code & ~1u;
    top -= 6;
    *top = (uintptr_t)argument;
    return top - 8;
}
KERNEL int xTaskCreate(TaskFunction_t code, const char *name, uint16_t words, void *argument,
                       uint32_t priority, void **handle)
{
    static StackType_t heap[1024];
    static uint32_t used;
    vPortEnterCritical();
    if (used + words > 1024)
        return 0;
    used += words;
    vPortExitCritical();
    device = (uintptr_t)pxPortInitialiseStack(heap + used, code, argument) + priority;
    return 1;
}
KERNEL void *xTaskCreateStatic(TaskFunction_t code, const char *name, uint32_t words,
                               void *argument, uint32_t priority, StackType_t *stack,
                               StaticTask_t *memory)
{
    memory->inside[0] = (uintptr_t)pxPortInitialiseStack(stack + words, code, argument);
    device = priority;
    return memory;
}
KERNEL void vTaskSwitchContext(void) { device += 2; }
void PendSV_Handler(void) { vTaskSwitchContext(); }

KERNEL void vTaskStartScheduler(void)
{
    /* PendSV gets the lowest priority. */
    *(volatile uint32_t *)0xE000ED20 |= 0xF0u << 16;
    for (;;)
        device++;
}
KERNEL void vTaskDelay(uint32_t ticks) 
{
    vPortEnterCritical();
    device += ticks;
    vPortExitCritical();
}
KERNEL int xQueueGenericSend(QueueHandle_t queue, const void *item, uint32_t wait, int place)
{
    vPortEnterCritical();
    queue->value = *(const uint8_t *)item;
    device += wait + place;
    vPortExitCritical();
    return 1;
}
KERNEL int xQueueGenericSendFromISR(QueueHandle_t queue, const void *item, int *woken, int place)
{
    queue->value = *(const uint8_t *)item;
    if (woken)
        *woken = place == 0;
    return 1;
}
KERNEL int xQueueReceive(QueueHandle_t queue, void *item, uint32_t wait)
{
    vPortEnterCritical();
    *(uint8_t *)item = queue->value;
    device += wait;
    vPortExitCritical();
    return 1;
}
KERNEL void vPortYieldFromISR(void) { *(volatile uint32_t *)0xE000ED04 = 1u << 28; }
