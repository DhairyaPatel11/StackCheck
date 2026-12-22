/* Task creation that is hard to read from machine code. Only for tests: every
 * task must be found with the right stack, or reported as not readable. */
#include "rtos.h"

volatile uint8_t mode;

#define TASK(name) \
    static void name(void *argument) { for (;;) mode += sizeof #name; }
TASK(plain)
TASK(in_switch_a)
TASK(in_switch_b)
TASK(in_switch_c)
TASK(in_switch_d)
TASK(after_switch)
TASK(large)
TASK(two_layers)
TASK(chosen_size)
TASK(chosen_code)
TASK(other_code)
TASK(in_loop)
TASK(read_size)
TASK(in_table)
TASK(changed_attributes)
TASK(at_end)
TASK(last)

__attribute__((noinline)) static int inner(uint16_t depth, TaskFunction_t code)
{
    return xTaskCreate(code, "inner", depth, 0, 1, 0);
}

__attribute__((noinline)) static int outer(int unused, uint16_t depth)
{
    return inner(depth, two_layers);
}

static osThreadAttr_t writable = {.stack_size = 640};

static const struct { TaskFunction_t code; uint16_t depth; } table[] = {{in_table, 77}};

void Reset_Handler(void)
{
    xTaskCreate(plain, "", 100, 0, 1, 0);
    switch (mode) {
    case 0: xTaskCreate(in_switch_a, "", 101, 0, 1, 0); break;
    case 1: xTaskCreate(in_switch_b, "", 102, 0, 1, 0); /* fall through */
    case 2: xTaskCreate(in_switch_c, "", 103, 0, 1, 0); break;
    case 3: mode = 9; break;
    case 4: mode = 7; break;
    case 5: xTaskCreate(in_switch_d, "", 104, 0, 1, 0); break;
    case 6: mode = 1; break;
    }
    xTaskCreate(after_switch, "", 105, 0, 1, 0);
    xTaskCreate(large, "", 0x4321, 0, 1, 0);
    outer(1, 106);
    xTaskCreate(chosen_size, "", mode ? 107 : 207, 0, 1, 0);
    xTaskCreate(mode ? chosen_code : other_code, "", 108, 0, 1, 0);
    for (int i = 0; i < mode; i++)
        xTaskCreate(in_loop, "", 109, 0, 1, 0);
    xTaskCreate(read_size, "", mode, 0, 1, 0);
    for (unsigned i = 0; i < mode; i++)
        xTaskCreate(table[i].code, "", table[i].depth, 0, 1, 0);
    writable.stack_size += mode;
    osThreadNew(changed_attributes, 0, &writable);
    xTaskCreate(at_end, "", 110, 0, 1, 0);
    xTaskCreate(last, "", 111, 0, 1, 0);
}
