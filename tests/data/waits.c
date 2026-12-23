/* What GCC makes of loops that wait for an interrupt. The names say what must
   be found: bad_ must be reported, ok_ must not. unsure_ may be reported, as a
   failure or a note: the machine code does not always tell the two apart. */
#include <stdint.h>
#define ALONE __attribute__((noinline))

int ready, stop, never_written;
uint8_t byte;
static int count;
struct { int a; int done; } state;
volatile int right;
volatile int sink;

ALONE void bad_not(void) { while (!ready); }
ALONE void bad_equal(void) { while (byte != 3) {} sink = 1; }
ALONE void bad_static(void) { while (count < 10); sink = 3; }
ALONE void bad_body(void) { int n = 0; while (!ready) n++; sink = n; }
ALONE void bad_two(void) { while (!ready && !stop); sink = 7; }
ALONE void bad_bit(void) { while (!(ready & 4)); sink = 8; }
ALONE void unsure_member(void) { while (!state.done); sink = 4; }

ALONE void ok_volatile(void) { while (!right); }
ALONE void ok_stops_on_purpose(void)
{
    if (stop) {
        for (;;)
            ;
    }
    sink = 1;
}
ALONE void ok_volatile_stops(void) { if (right) for (;;); sink = 2; }
ALONE void ok_barrier(void) { while (!ready) __asm volatile("" ::: "memory"); }
ALONE void ok_never_written(void) { while (!never_written); }
ALONE void ok_calls(void) { while (!ready) ok_volatile(); }

void TIM2(void)
{
    ready = 1; byte = 3; count++; state.done = 1; stop = 1; right = 1;
}

int main(void)
{
    bad_not(); bad_equal(); bad_static(); bad_body(); bad_two(); bad_bit();
    unsure_member(); ok_volatile(); ok_stops_on_purpose(); ok_volatile_stops();
    ok_barrier(); ok_never_written(); ok_calls();
    return 0;
}

void Reset_Handler(void) { main(); for (;;); }
void unused(void) { for (;;); }
extern uint32_t _stack_top;
__attribute__((section(".vectors"), used)) const void *const vectors[16 + 32] = {
    &_stack_top, Reset_Handler, [2] = unused, unused, [16 + 28] = TIM2,
};
