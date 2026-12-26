#include <stdint.h>
void sensor_init(void);
/* One sample of the temperature sensor, 0 to 4095. Waits until it is there. */
uint16_t sensor_read(void);
