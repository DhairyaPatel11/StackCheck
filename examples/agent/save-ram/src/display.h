#include <stdint.h>
#define HISTORY 400
extern uint16_t brightness_table[512];
extern uint16_t history[HISTORY];
void display_task(void *argument);
