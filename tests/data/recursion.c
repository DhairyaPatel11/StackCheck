/* Functions that call themselves, each a task's work of its own. */
#define ALONE __attribute__((noinline, noclone, noipa))
volatile int sink;
extern unsigned _stack_top;

ALONE int leaf(int n) { volatile char room[64]; room[n & 63] = 1; return room[0]; }
/* Calls itself, and needs the most after the last call. */
ALONE int direct(int n) { volatile int a[4]; a[0] = n; int r = n ? direct(n - 1) : leaf(n); return r + a[0]; }
/* Two in a circle */
ALONE int odd(int n);
ALONE int even(int n) { volatile int a[2]; a[0] = n; int r = n ? odd(n - 1) : leaf(n); return r + a[0]; }
ALONE int odd(int n) { volatile int a[8]; a[0] = n; int r = n ? even(n - 1) : 0; return r + a[0]; }
/* A circle with a function in it that also calls itself */
ALONE int outer(int n);
ALONE int inner(int n) { volatile int a[3]; a[0] = n; int r = n & 1 ? inner(n - 1) : n ? outer(n - 1) : 0; return r + a[0]; }
ALONE int outer(int n) { volatile int a[5]; a[0] = n; int r = n ? inner(n - 1) : leaf(n); return r + a[0]; }

int main(void) { sink = direct(3) + even(5) + outer(4); return 0; }
void Reset_Handler(void) { main(); for (;;); }
void unused(void) { for (;;); }
__attribute__((section(".vectors"), used)) const void *const vectors[16] = {
    &_stack_top, Reset_Handler, unused, unused,
};
