#ifndef EVENTS_H
#define EVENTS_H
#include <stdint.h>

/* Tells the user interface that something changed. */
void events_post(uint8_t event);
void events_post_from_isr(uint8_t event);
uint8_t events_wait(void);
#endif
