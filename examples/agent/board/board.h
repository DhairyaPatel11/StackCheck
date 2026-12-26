/* The parts of an STM32F407 and of FreeRTOS that these projects use, so that
 * they need no other files. The functions do as little as possible. */
#ifndef BOARD_H
#define BOARD_H
#include <stddef.h>
#include <stdint.h>

/* ---- FreeRTOS ---- */
/* Stacks and data of the tasks that xTaskCreate makes come from here. */
#define configTOTAL_HEAP_SIZE 5120
typedef void (*TaskFunction_t)(void *);
typedef uint32_t StackType_t;
typedef struct { uint32_t inside[20]; } StaticTask_t;
typedef struct { uint32_t value; } Queue_t;
typedef Queue_t *QueueHandle_t;
#define portMAX_DELAY 0xffffffffu
/* Interrupts that call FreeRTOS need this priority or a larger number. */
#define configLIBRARY_MAX_SYSCALL_INTERRUPT_PRIORITY 5

/* `words` is the size of the stack in units of 4 bytes. */
void *pvPortMalloc(size_t size);
void vPortFree(void *memory);
/* Returns 1, or -1 if the heap is too small. */
int xTaskCreate(TaskFunction_t code, const char *name, uint16_t words, void *argument,
                uint32_t priority, void **handle);
void *xTaskCreateStatic(TaskFunction_t code, const char *name, uint32_t words, void *argument,
                        uint32_t priority, StackType_t *stack, StaticTask_t *memory);
void vTaskStartScheduler(void);
void vTaskDelay(uint32_t ticks);
int xQueueGenericSend(QueueHandle_t queue, const void *item, uint32_t wait, int place);
int xQueueGenericSendFromISR(QueueHandle_t queue, const void *item, int *woken, int place);
int xQueueReceive(QueueHandle_t queue, void *item, uint32_t wait);
void vPortYieldFromISR(void);
#define xQueueSend(queue, item, wait) xQueueGenericSend(queue, item, wait, 0)
#define xQueueSendFromISR(queue, item, woken) xQueueGenericSendFromISR(queue, item, woken, 0)
#define portYIELD_FROM_ISR(woken) do { if (woken) vPortYieldFromISR(); } while (0)

/* ---- The microcontroller ---- */
/* In the order of a USART */
typedef struct { volatile uint32_t SR, DR, BRR, CR; } Peripheral;
#define ADC1 ((Peripheral *)0x40012000)
#define USART1 ((Peripheral *)0x40011000)
#define GPIOD ((Peripheral *)0x40020C00)
#define EXTI ((Peripheral *)0x40013C00)

enum { EXTI0_IRQn = 6, ADC_IRQn = 18, USART1_IRQn = 37 };
void HAL_NVIC_SetPriority(int interrupt, uint32_t level, uint32_t sub);
void HAL_NVIC_EnableIRQ(int interrupt);
void HAL_Delay(uint32_t milliseconds);

typedef struct { uint8_t *buffer; } UART_HandleTypeDef;
int HAL_UART_Receive_DMA(UART_HandleTypeDef *uart, uint8_t *data, uint16_t size);
/* 64 KB that only the processor can use, without waiting for the DMA. */
#define CCM_RAM __attribute__((section(".ccm")))

int main(void);
#endif
