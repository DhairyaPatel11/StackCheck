#include <stdint.h>
enum { EVENT_BUTTON = 1, EVENT_TIMEOUT, EVENT_REDRAW };
void events_post(uint8_t event);
uint8_t events_wait(void);
