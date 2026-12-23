/* Code that can crash, for `stackcheck crash`. Nothing here was run on a chip:
 * the tests calculate which registers the processor would save. */

/* Without <stdint.h>, so the debug information names no folder of a computer. */
typedef __UINT8_TYPE__ uint8_t;
typedef __UINT32_TYPE__ uint32_t;
typedef __UINT64_TYPE__ uint64_t;

struct sensor {
    uint32_t id;
    uint32_t last;
    uint32_t offset;
};

typedef void (*callback)(void);

struct packet {
    uint8_t kind;
    uint8_t data[15];
};

uint32_t result;
callback on_done;
struct packet received;

extern uint32_t _stack_top;

/* A null pointer: reads address 8. */
__attribute__((noinline)) uint32_t read_offset(const struct sensor *sensor)
{
    return sensor->offset;
}

__attribute__((noinline)) uint32_t average(uint32_t total, uint32_t count)
{
    return total / count;
}

/* GCC reads both words with one LDRD, which needs an address divisible by 4. */
__attribute__((noinline)) uint64_t timestamp(const uint8_t *bytes)
{
    return *(const uint64_t *)bytes;
}

/* On a chip where the clock of this peripheral is off. */
__attribute__((noinline)) void start_transfer(uint32_t length)
{
    *(volatile uint32_t *)0x40020010 = length;
    result = length;
}

__attribute__((noinline)) void finish(void)
{
    result++;
    if (result != 7)
        on_done();
    result++;
}

/* GCC sees that this cannot be right, and stops the program there. */
__attribute__((noinline)) uint32_t give_up(void)
{
    __builtin_trap();
}

static void work(void)
{
    result += read_offset(0);
    result += average(result, received.data[0]);
    result += (uint32_t)timestamp(&received.data[1]);
    start_transfer(result);
    finish();
    if (result == 99)
        give_up();
}

void TIM2_IRQHandler(void)
{
    result = average(result, received.kind);
}

int main(void)
{
    for (;;)
        work();
}

void Reset_Handler(void)
{
    main();
}

void HardFault_Handler(void)
{
    for (;;) {
    }
}

void Default_Handler(void)
{
    for (;;) {
    }
}

__attribute__((section(".vectors"), used)) static void (*const vectors[16 + 29])(void) = {
    (void (*)(void)) & _stack_top,
    Reset_Handler,
    Default_Handler,
    HardFault_Handler,
    [16 + 28] = TIM2_IRQHandler,
};
