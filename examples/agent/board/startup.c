#include "board.h"

extern uint32_t _stack_top, _data_load, _data_start, _data_end, _bss_start, _bss_end;

void Reset_Handler(void)
{
    uint32_t *from = &_data_load;
    for (volatile uint32_t *to = &_data_start; to < &_data_end; to++)
        *to = *from++;
    for (volatile uint32_t *to = &_bss_start; to < &_bss_end; to++)
        *to = 0;
    main();
    for (;;)
        ;
}
void Default_Handler(void)
{
    for (;;)
        ;
}
#define HANDLER(name) void name(void) __attribute__((weak, alias("Default_Handler")))
HANDLER(NMI_Handler);
HANDLER(HardFault_Handler);
HANDLER(PendSV_Handler);
HANDLER(EXTI0_IRQHandler);
HANDLER(ADC_IRQHandler);
HANDLER(USART1_IRQHandler);

__attribute__((section(".vectors"), used)) void (*const vectors[16 + 82])(void) = {
    [0] = (void (*)(void)) & _stack_top,
    [1] = Reset_Handler,
    [2] = NMI_Handler,
    [3] = HardFault_Handler,
    [4 ... 6] = Default_Handler,
    [11 ... 12] = Default_Handler,
    [14] = PendSV_Handler,
    [15] = Default_Handler,
    [16 ... 97] = Default_Handler,
    [16 + EXTI0_IRQn] = EXTI0_IRQHandler,
    [16 + ADC_IRQn] = ADC_IRQHandler,
    [16 + USART1_IRQn] = USART1_IRQHandler,
};
