/* FreeRTOS's heap is too small: the last queue does not fit any more.
 *
 * A small stand-in for FreeRTOS with its names. tests/external.rs builds it
 * with other sizes and compares with `expected`, which the compiler works out. */
#ifndef HEAP
#define HEAP 2600
#endif
#include <stdint.h>
#include <stddef.h>
#define NOINLINE __attribute__((noinline))
#define UP(n) (((n) + 7u) & ~7u)
#define B(n) UP((n) + 8)
#define DEVICE (*(volatile uint32_t *)0x40001000)

typedef struct { uint32_t words[18]; } Queue;
typedef struct { uint32_t words[23]; } Block;
typedef void (*Code)(void *);

static struct { void *next; size_t size; } xStart, *pxEnd;
static uint8_t ucHeap[HEAP] __attribute__((aligned(8)));
static size_t used;
static Block *ready;
static uint32_t nesting;

NOINLINE void *pvPortMalloc(size_t size)
{
    void *place = 0;
    size = B(size);
    xStart.size = used;
    if (used + size <= HEAP - 8) {
        place = &ucHeap[used + 8];
        used += size;
        pxEnd = (void *)&ucHeap[HEAP - 8];
    }
    return place;
}
NOINLINE void vPortFree(void *place) { if (place) used -= 8; }
NOINLINE void enter(void) { __asm__ volatile("cpsid i"); nesting++; }
NOINLINE void leave(void) { if (--nesting == 0) __asm__ volatile("cpsie i"); }
NOINLINE void clear(void *to, size_t n) { volatile uint8_t *p = to; while (n--) *p++ = 0; }
void *memset(void *to, int v, size_t n) { volatile uint8_t *p = to; while (n--) *p++ = (uint8_t)v; return to; }

NOINLINE void *xQueueGenericCreate(uint32_t length, uint32_t size, uint8_t type)
{
    Queue *queue = 0;
    if (length > 0 && (uint64_t)length * size <= 0xffffffffu - sizeof(Queue)) {
        queue = pvPortMalloc(sizeof(Queue) + length * size);
        if (queue) { enter(); clear(queue, sizeof *queue); queue->words[0] = type; leave(); }
    }
    return queue;
}
NOINLINE int xTaskCreate(Code code, const char *name, uint16_t depth, void *with, uint32_t priority, Block **handle)
{
    uint32_t *stack = pvPortMalloc((size_t)depth * 4);
    Block *block = 0;
    if (stack) {
        block = pvPortMalloc(sizeof *block);
        if (block) { clear(block, sizeof *block); block->words[0] = (uint32_t)stack; }
        else vPortFree(stack);
    }
    if (!block) return -1;
    block->words[1] = (uint32_t)code; block->words[2] = (uint32_t)with;
    block->words[3] = priority; block->words[4] = (uint32_t)name;
    if (handle) *handle = block;
    enter(); if (!ready) ready = block; leave();
    return 1;
}
static void prvIdleTask(void *with) { (void)with; for (;;) __asm__ volatile("wfi"); }
NOINLINE void vTaskStartScheduler(void)
{
    if (xTaskCreate(prvIdleTask, "idle", 64, 0, 0, 0) == 1) __asm__ volatile("svc 0");
}
void vTaskSwitchContext(void) { }

static void *commands;
static void stop(void) { __asm__ volatile("cpsid i"); for (;;) ; }
static void worker(void *with) { uint32_t n = 0; (void)with; for (;;) DEVICE = n++; }
static void reader(void *with) { (void)with; commands = xQueueGenericCreate(3, 20, 0); for (;;) DEVICE = 1; }
static int launch(Code code, uint32_t bytes) { Block *handle; return xTaskCreate(code, "x", bytes / 4, 0, 2, &handle); }

int main(void)
{
    void *samples = xQueueGenericCreate(4, 16, 0);
    if (!samples) stop();
    while (!(DEVICE & 1)) ;
    vPortFree(pvPortMalloc(400));
    for (int n = 0; n < 3; n++) if (!xQueueGenericCreate(1, 0, 1)) stop();
    if (xTaskCreate(worker, "w", 128, 0, 1, 0) != 1) stop();
    if (launch(reader, 1000) != 1) stop();
    if (DEVICE & 2) pvPortMalloc(3000);
    vTaskStartScheduler();
    for (;;) ;
}
extern uint32_t _stack_top;
void Reset_Handler(void) { main(); for (;;) ; }
void unused_interrupt(void) { for (;;) ; }
__attribute__((section(".vectors"), used)) void *const vectors[16] = { &_stack_top, Reset_Handler, unused_interrupt, unused_interrupt };
#define TASK(bytes) (B(bytes) + B(sizeof(Block)))
__attribute__((used)) const uint32_t expected =
    B(sizeof(Queue) + 64) + 3 * B(sizeof(Queue)) + TASK(512) + TASK(1000) + TASK(256) + B(sizeof(Queue) + 60);
