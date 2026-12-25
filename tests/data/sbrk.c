/* Ways to write _sbrk, which gives malloc its memory. KIND chooses one. */
#include <stdint.h>
#define ALONE __attribute__((noinline, noclone))
#define KERNEL __attribute__((noipa))
typedef void (*code_t)(void *);
extern char end, _stack_top;
volatile uintptr_t created[2];
volatile int sink;
int errno;

/* Stand in for the kernel and the C library. */
KERNEL int xTaskCreate(code_t code, const char *name, uint16_t depth, void *a, uint32_t b, void **c)
{
    created[0] = (uintptr_t)code; created[1] = depth;
    return 1;
}
KERNEL void vTaskDelay(uint32_t ticks) { sink = (int)ticks; }
KERNEL void lock_heap(void) { sink = 1; }
KERNEL int scheduler_runs(void) { return sink; }
KERNEL int *__errno(void) { return &errno; }
KERNEL int _write(int file, const char *text, int size) { sink = *text; return size; }

#define FULL do { *__errno() = 12; return (void *)-1; } while (0)

KERNEL void *_sbrk(int more)
{
    static char *heap_end;
    char *before;
#if KIND == 0 /* libnosys: no limit */
    if (heap_end == 0) heap_end = &end;
    before = heap_end;
    heap_end += more;
    return before;
#elif KIND == 1 /* earlier STM32CubeMX and librdimon: the stack pointer */
    register char *stack __asm("sp");
    if (heap_end == 0) heap_end = &end;
    before = heap_end;
    if (heap_end + more > stack) FULL;
    heap_end += more;
    return before;
#elif KIND == 2 /* STM32CubeIDE: the end of the RAM without a reserve */
    const uint8_t *limit = (uint8_t *)((uint32_t)&_stack_top - 1024);
    if (heap_end == 0) heap_end = &end;
    if ((uint8_t *)heap_end + more > limit) FULL;
    before = heap_end;
    heap_end += more;
    return before;
#elif KIND == 3 /* the stack pointer with a reserve, and a message */
    register char *stack __asm("sp");
    if (!heap_end) heap_end = &end;
    before = heap_end;
    if (heap_end + more > stack - 512) {
        _write(1, "Heap and stack collision\n", 25);
        FULL;
    }
    heap_end += more;
    return before;
#elif KIND == 4 /* the main stack pointer, also in a task */
    char *stack;
    __asm volatile("mrs %0, msp" : "=r"(stack));
    if (!heap_end) heap_end = &end;
    before = heap_end;
    if (heap_end + more > stack) FULL;
    heap_end += more;
    return before;
#elif KIND == 5 /* something else happens first */
    lock_heap();
    if (!heap_end) heap_end = &end;
    before = heap_end;
    heap_end += more;
    return before;
#elif KIND == 6 /* no heap at all */
    FULL;
#elif KIND == 7 /* the stack pointer, but only before the scheduler starts */
    register char *stack __asm("sp");
    char *limit = scheduler_runs() ? &_stack_top - 1024 : stack;
    if (!heap_end) heap_end = &end;
    before = heap_end;
    if (heap_end + more > limit) FULL;
    heap_end += more;
    return before;
#elif KIND == 8 /* no limit, in an array */
    static char heap[256];
    static int used;
    before = heap + used;
    used += more;
    return before;
#endif
}

KERNEL void *malloc(unsigned size) { return _sbrk((int)size); }
ALONE static void *get(unsigned size) { return malloc(size); }

static void worker(void *p)
{
    for (;;) { *(volatile char *)get(40) = 1; vTaskDelay(1); }
}
int main(void)
{
    xTaskCreate(worker, "worker", 128, 0, 1, 0);
    return 0;
}
void Reset_Handler(void) { main(); for (;;); }
void unused(void) { for (;;); }
__attribute__((section(".vectors"), used)) const void *const vectors[16] = {
    &_stack_top, Reset_Handler, unused, unused,
};
