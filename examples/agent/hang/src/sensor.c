#include "sensor.h"
#include "board.h"

static int sample_ready;
static uint16_t sample;

void ADC_IRQHandler(void)
{
    sample = ADC1->DR;
    sample_ready = 1;
}

void sensor_init(void)
{
    HAL_NVIC_SetPriority(ADC_IRQn, 6, 0);
    HAL_NVIC_EnableIRQ(ADC_IRQn);
}

uint16_t sensor_read(void)
{
    sample_ready = 0;
    ADC1->CR = 1u << 30;
    while (!sample_ready) {
    }
    return sample;
}
