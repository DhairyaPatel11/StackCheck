/* Tasks that end, and tasks that do not. The names say what must be found:
   bad_ can return, ok_ cannot, unsure_ depends on something not known. */
#include <stdint.h>
#define ALONE __attribute__((noinline, noclone))
#define KERNEL __attribute__((noipa))
typedef void (*code_t)(void *);
volatile int input, sink;
volatile uintptr_t created[2];
void *handle;
void (*volatile callback)(void);

/* Stand in for the kernel. */
KERNEL int xTaskCreate(code_t code, const char *name, uint16_t depth, void *a, uint32_t b, void **c)
{
    created[0] = (uintptr_t)code; created[1] = depth;
    return 1;
}
KERNEL void vTaskDelete(void *task) { sink = (int)(uintptr_t)task; }
KERNEL void vTaskDelay(uint32_t ticks) { sink = (int)ticks; }
__attribute__((used)) static void prvTaskExitError(void) { for (;;); }

ALONE static void stop(void) { sink = 9; for (;;); }
ALONE static void end_me(void) { sink = 8; vTaskDelete(0); }
ALONE static int work(int n) { sink = n; return input; }
ALONE static void sometimes_stops(int n) { if (n) stop(); sink = n; }
ALONE static int again(int n) { return n ? again(n - 1) + sink : input; }

static void bad_ends(void *p) { work(1); }
static void bad_empty(void *p) { }
static void bad_early(void *p) { if (work(2)) return; for (;;) vTaskDelay(1); }
static void bad_flag(void *p) { while (input) vTaskDelay(1); sink = 1; }
static void bad_break(void *p) { for (;;) { if (work(3) == 7) break; vTaskDelay(2); } sink = 2; }
static void bad_switch(void *p)
{
    for (;;) switch (input) {
        case 0: work(0); break;
        case 1: work(11); break;
        case 2: vTaskDelay(1); break;
        case 3: sink = 5; return;
        case 4: work(4); break;
        case 5: work(15); break;
    }
}
static void bad_deletes_another(void *p) { vTaskDelete((void *)0x20000100); }
static void bad_stops_sometimes(void *p) { sometimes_stops(input); }
static void bad_recursion(void *p) { sink = again(input); }

static void ok_loop(void *p) { for (;;) vTaskDelay(1); }
static void ok_deletes(void *p) { work(4); vTaskDelete(0); }
static void ok_early(void *p) { if (work(5)) { vTaskDelete(0); return; } for (;;) vTaskDelay(1); }
static void ok_helper(void *p) { work(6); end_me(); }
static void ok_stops(void *p) { work(7); stop(); }
static void ok_switch(void *p)
{
    for (;;) switch (input) {
        case 0: work(0); break;
        case 1: work(11); break;
        case 2: vTaskDelay(1); break;
        case 3: sink = 5; break;
        case 4: work(4); break;
        case 5: work(15); break;
    }
}
static void ok_callback(void *p) { for (;;) callback(); }

static void unsure_handle(void *p) { work(8); vTaskDelete(handle); }
static void unsure_callback(void *p) { callback(); }

#define START(name) xTaskCreate(name, #name, 128, 0, 1, 0);
int main(void)
{
    START(bad_ends) START(bad_empty) START(bad_early) START(bad_flag) START(bad_break)
    START(bad_switch) START(bad_deletes_another) START(bad_stops_sometimes) START(bad_recursion)
    START(ok_loop) START(ok_deletes) START(ok_early) START(ok_helper) START(ok_stops)
    START(ok_switch) START(ok_callback) START(unsure_handle) START(unsure_callback)
    return 0;
}
void Reset_Handler(void) { main(); for (;;); }
void unused(void) { for (;;); }
extern uint32_t _stack_top;
__attribute__((section(".vectors"), used)) const void *const vectors[16] = {
    &_stack_top, Reset_Handler, unused, unused,
};
