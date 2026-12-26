#include <stdint.h>
/* The longest message, without the time in front of it. */
#define LOG_LENGTH 300
/* Sends one message with the time. Longer texts are cut. */
void log_write(uint32_t time, const char *text);
