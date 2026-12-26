#include "storage.h"
#include "board.h"

#define FLASH_CONTROL ((Peripheral *)0x40023C00)
#define FLASH_BUSY 0x10000

static uint32_t values[256];
static uint32_t changed[8];

void storage_put(uint8_t key, uint32_t value)
{
    if (values[key] == value)
        return;
    values[key] = value;
    changed[key >> 5] |= 1u << (key & 31);
}

uint32_t storage_get(uint8_t key)
{
    return values[key];
}

void storage_flush(void)
{
    for (uint32_t key = 0; key < 256; key++) {
        if (!(changed[key >> 5] >> (key & 31) & 1))
            continue;
        FLASH_CONTROL->DR = values[key];
        while (FLASH_CONTROL->SR & FLASH_BUSY)
            vTaskDelay(1);
        changed[key >> 5] &= ~(1u << (key & 31));
    }
}
