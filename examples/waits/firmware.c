/* Waits that GCC makes into an empty endless loop, because it knows the value.
   The names say what `stackcheck check` must find: bad_ must fail, note_ must get a note, and
   ok_ nothing. */
typedef __UINT32_TYPE__ uint32_t; /* stdint.h would bring its folder into the ELF */
#define ALONE __attribute__((noinline))
#define DEVICE (*(volatile uint32_t *)0x40012000)

static int gone;             /* GCC removes it */
static int again;            /* read in one of the loops */
int kept;                    /* used elsewhere, so it stays */
static volatile int right;
static int result;
static const int constant = 5; /* GCC removes it, but it cannot change */

ALONE int bad_removed(void) { gone = 0; DEVICE = 1; while (!gone); return DEVICE; }
/* GCC reads it again each time. */
ALONE int ok_body(void)
{
    again = 0;
    DEVICE = 2;
    while (!again)
        __asm volatile("nop");
    return DEVICE;
}
ALONE void note_removed(void) { gone = 0; DEVICE = 3; while (!gone); DEVICE = 4; }
ALONE int bad_kept(void) { kept = 0; DEVICE = 5; while (!kept); return DEVICE; }
ALONE void note_kept(void) { kept = 0; DEVICE = 6; while (!kept); DEVICE = 7; }

ALONE int ok_right(void) { right = 0; DEVICE = constant; while (!right); return DEVICE; }
ALONE int ok_ends(void) { gone = 0; DEVICE = 9; return DEVICE; }
ALONE void ok_error_handler(void) { DEVICE = 10; for (;;); }
ALONE int ok_can_return(int n) { DEVICE = 11; if (n) for (;;); return DEVICE; }

void TIM2(void) { gone = 1; again = 1; kept++; right++; result++; }

int main(void)
{
    /* Each could be the first that never ends, so GCC must not know which. */
    switch (DEVICE) {
    case 0: return bad_removed();
    case 1: return ok_body();
    case 2: note_removed(); break;
    case 3: return bad_kept();
    case 4: note_kept(); break;
    case 5: return ok_right();
    case 6: return ok_ends();
    case 7: ok_error_handler(); break;
    case 8: return ok_can_return(DEVICE);
    case 9: return kept + result;
    }
    for (;;);
}

void Reset_Handler(void) { main(); for (;;); }
void unused(void) { for (;;); }
extern uint32_t _stack_top;
__attribute__((section(".vectors"), used)) const void *const vectors[16 + 32] = {
    &_stack_top, Reset_Handler, [2] = unused, unused, [16 + 28] = TIM2,
};
