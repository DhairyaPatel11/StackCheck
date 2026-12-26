#include "button.h"
#include "board.h"
#include "events.h"

static uint32_t presses;

static void button_pressed(void)
{
    presses++;
    events_post(EVENT_BUTTON);
}

void EXTI0_IRQHandler(void)
{
    EXTI->SR = 1;
    if (GPIOD->DR & 1)
        button_pressed();
}

void button_init(void)
{
    EXTI->CR |= 1;
    /* Nobody should wait for a button. */
    HAL_NVIC_SetPriority(EXTI0_IRQn, 2, 0);
    HAL_NVIC_EnableIRQ(EXTI0_IRQn);
}
