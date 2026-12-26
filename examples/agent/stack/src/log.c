#include "log.h"
#include "board.h"

static void send(const char *text, uint32_t length)
{
    for (uint32_t i = 0; i < length; i++) {
        while (!(USART1->SR & 1u << 7)) {
        }
        USART1->DR = text[i];
    }
}

static uint32_t add_number(char *line, uint32_t at, uint32_t value)
{
    char digits[10];
    uint32_t count = 0;
    do {
        digits[count++] = '0' + value % 10;
        value /= 10;
    } while (value > 0);
    while (count > 0)
        line[at++] = digits[--count];
    return at;
}

void log_write(uint32_t time, const char *text)
{
    char line[LOG_LENGTH + 16];
    uint32_t at = add_number(line, 0, time);
    line[at++] = ' ';
    for (uint32_t i = 0; text[i] && i < LOG_LENGTH; i++)
        line[at++] = text[i];
    line[at++] = '\r';
    line[at++] = '\n';
    send(line, at);
}
