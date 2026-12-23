/* Calls through function pointers, in the forms that firmware uses them.
 * The name of each caller says what `stackcheck pointers` must answer:
 * all_...  every possible target is known, and it calls yes_ functions only
 * some_... the targets that the code shows are found, but there may be more
 * open_... nothing can be said without the source
 * A function called no_... must never be listed as a target. */
#include <stdint.h>

#define NOINLINE __attribute__((noinline, noclone))
volatile uint32_t device;

#define TARGET(name, words)                                                    \
    NOINLINE void name(uint32_t n)                                             \
    {                                                                          \
        volatile uint32_t buffer[words];                                       \
        for (uint32_t i = 0; i < words; i++)                                   \
            buffer[i] = n + i;                                                 \
        device = buffer[n % 4];                                                \
    }

typedef void (*action)(uint32_t);

/* ---- A constant table, chosen by index or walked through ---- */
TARGET(yes_table_a, 10)
TARGET(yes_table_b, 60)
TARGET(yes_table_c, 20)
struct command { uint32_t id; action run; const char *help; };
const struct command commands[] = {
    {7, yes_table_a, "a"}, {9, yes_table_b, "b"}, {12, yes_table_c, "c"},
};
NOINLINE void all_table_index(uint32_t n) { commands[n & 1].run(n); device++; }
NOINLINE void all_table_search(uint32_t id)
{
    for (uint32_t i = 0; i < 3; i++)
        if (commands[i].id == id) {
            commands[i].run(id);
            device++;
        }
}

/* ---- A driver: a constant structure given as an argument ---- */
TARGET(yes_uart_write, 12)
TARGET(no_uart_reset, 5)
TARGET(yes_spi_write, 25)
struct driver { action reset; action write; };
const struct driver uart = {no_uart_reset, yes_uart_write};
const struct driver spi = {no_uart_reset, yes_spi_write};
NOINLINE void all_driver(const struct driver *d, uint32_t n) { d->write(n); device++; }
/* The Zephyr way: the device points to its functions. */
TARGET(yes_adc_read, 15)
struct api { action open; action read; };
const struct api adc_api = {no_uart_reset, yes_adc_read};
struct device { const char *name; const struct api *api; };
const struct device adc = {"adc", &adc_api};
NOINLINE void all_device(const struct device *d, uint32_t n) { d->api->read(n); device++; }

/* ---- A function given as an argument ---- */
TARGET(yes_given_a, 8)
TARGET(yes_given_b, 9)
NOINLINE void all_given(action f) { f(1); device++; }
NOINLINE void helper_passes_on(uint32_t n, action f) { device = n; all_given(f); device++; }

/* ---- Variables ---- */
TARGET(yes_registered, 30)
TARGET(yes_initial, 11)
static action on_receive;
action on_error = yes_initial;
NOINLINE void set_receiver(action f) { on_receive = f; }
NOINLINE void some_registered(uint32_t n) { if (on_receive) on_receive(n); device++; }
NOINLINE void some_initial(uint32_t n) { on_error(n); device++; }
/* A handle that holds its own callback, as in the STM32 HAL */
TARGET(yes_handle, 13)
struct handle { uint32_t base; action done; };
struct handle dma;
__attribute__((noinline, noclone, noipa)) void dma_register(struct handle *h, action f) { h->done = f; }
NOINLINE void some_handle(struct handle *h) { h->done(h->base); device++; }

/* ---- Not possible to know ---- */
TARGET(no_far, 40)
extern volatile action *volatile hidden;
volatile action *volatile hidden;
NOINLINE void open_hidden(uint32_t n) { hidden[n](n); device++; }

/* ---- A task and an interrupt whose mistakes only a pointer leads to ---- */
NOINLINE void pxPortInitialiseStack(void) { device = 1; }
NOINLINE int xTaskCreate(void (*code)(void *), const char *name, uint16_t words,
                         void *argument, uint32_t priority, void **handle)
{
    pxPortInitialiseStack();
    return device = words + priority + (code != 0);
}
NOINLINE void vTaskSwitchContext(void) { device += 2; }
NOINLINE int xQueueGenericSend(uint32_t value) { return device = value; }
/* The deepest command needs 240 B, and the stack has 256 B. */
void table_task(void *argument)
{
    for (;;)
        all_table_index(device);
}
NOINLINE void yes_quick(uint32_t n) { device = n; }
NOINLINE void yes_blocking(uint32_t n) { xQueueGenericSend(n); device++; }
static const action events[] = {yes_quick, yes_blocking};
void all_events_handler(void) { events[device % 2](8); device++; }

int main(void)
{
    xTaskCreate(table_task, "table", 64, 0, 1, 0);
    vTaskSwitchContext();
    all_table_index(device);
    all_table_search(device);
    all_driver(&uart, 1);
    all_driver(&spi, 2);
    all_device(&adc, 3);
    all_given(yes_given_a);
    helper_passes_on(4, yes_given_b);
    set_receiver(yes_registered);
    some_registered(5);
    some_initial(6);
    dma_register(&dma, yes_handle);
    device++;
    some_handle(&dma);
    if (device == 99)
        hidden = (volatile action *)no_far;
    open_hidden(7);
    for (;;)
        device++;
}

void Reset_Handler(void) { main(); }
void unused_interrupt(void)
{
    for (;;)
        ;
}

extern uint32_t _stack_top;
__attribute__((section(".vectors"), used)) void (*const vectors[16 + 16])(void) = {
    (void (*)(void)) & _stack_top, Reset_Handler,
    [2 ... 6] = unused_interrupt, [11 ... 12] = unused_interrupt,
    [14 ... 31] = unused_interrupt,
    [16] = all_events_handler,
};
