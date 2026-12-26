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
/* Like heap_4: 8 bytes in front of each block, and the end takes 8 more. */
static struct { void *next; size_t size; } xStart, *pxEnd;
static uint8_t ucHeap[configTOTAL_HEAP_SIZE] __attribute__((aligned(8)));
KERNEL void *pvPortMalloc(size_t size)
{
    static size_t used;
    void *memory = 0;
    size = (size + 8 + 7) & ~7u;
    xStart.size = used;
    if (used + size <= configTOTAL_HEAP_SIZE - 8) {
        memory = &ucHeap[used + 8];
        used += size;
        pxEnd = (void *)&ucHeap[configTOTAL_HEAP_SIZE - 8];
    }
    return memory;
}
KERNEL void vPortFree(void *memory) { device = (uintptr_t)memory; }
KERNEL int xTaskCreate(TaskFunction_t code, const char *name, uint16_t words, void *argument,
                       uint32_t priority, void **handle)
{
    StackType_t *stack = pvPortMalloc((size_t)words * 4);
    if (!stack)
        return -1;
    StaticTask_t *memory = pvPortMalloc(sizeof *memory);
    if (!memory) {
        vPortFree(stack);
        return -1;
    }
    memory->inside[0] = (uintptr_t)pxPortInitialiseStack(stack + words, code, argument);
    vPortEnterCritical();
    device = priority;
    if (handle)
        *handle = memory;
    vPortExitCritical();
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
