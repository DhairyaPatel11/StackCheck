#include <stdint.h>
void serial_init(void);
/* Sends a text. The buffer must stay as it is until the next call returns. */
void serial_send(const char *text, uint32_t length);
