#include "board.h"
#include "modem.h"

/* The button must be stable for 20 ms. SysTick has priority 0, so it goes on. */
void EXTI0_IRQHandler(void)
{
    HAL_Delay(20);
    EXTI->SR = 1;
    if (GPIOD->DR & 1)
        modem_start();
}

static void modem_task(void *argument)
{
    modem_start();
    for (;;) {
        GPIOD->DR = modem_checksum();
        vTaskDelay(1000);
    }
}

int main(void)
{
    HAL_NVIC_SetPriority(EXTI0_IRQn, 15, 0);
    HAL_NVIC_EnableIRQ(EXTI0_IRQn);
    xTaskCreate(modem_task, "modem", 128, 0, 1, 0);
    vTaskStartScheduler();
    return 0;
}
