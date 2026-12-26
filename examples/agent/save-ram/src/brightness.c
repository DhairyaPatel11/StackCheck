#include "display.h"

/* What the eye sees as equal steps, 0 to 65535. */
#define V(i) (uint16_t)((uint32_t)(i) * (i) / 4)
#define V4(i) V(i), V(i + 1), V(i + 2), V(i + 3)
#define V16(i) V4(i), V4(i + 4), V4(i + 8), V4(i + 12)
#define V64(i) V16(i), V16(i + 16), V16(i + 32), V16(i + 48)
uint16_t brightness_table[512] = {
    V64(0), V64(64), V64(128), V64(192), V64(256), V64(320), V64(384), V64(448),
};
