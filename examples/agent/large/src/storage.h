#ifndef STORAGE_H
#define STORAGE_H
#include <stdint.h>

/* Values are kept in RAM first. storage_flush writes them to the flash. */
void storage_put(uint8_t key, uint32_t value);
uint32_t storage_get(uint8_t key);
void storage_flush(void);
#endif
