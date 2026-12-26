#include "command.h"
#include "board.h"
#include "display.h"

typedef void (*Command)(void);
static Command commands[4];
static Queue_t received;

static void send(const uint8_t *data, uint32_t size)
{
    for (uint32_t i = 0; i < size; i++) {
        while (!(USART1->SR & 1u << 7)) {
        }
        USART1->DR = data[i];
    }
}

static void say_version(void) { send((const uint8_t *)"1.4\r\n", 5); }

/* The history as text, sent in one piece, so that no other line gets in between. */
static void dump_history(void)
{
    uint8_t text[HISTORY * 6];
    uint32_t at = 0;
    for (uint32_t i = 0; i < HISTORY; i++) {
        uint32_t value = history[i];
        for (int digit = 4; digit >= 0; digit--) {
            text[at + digit] = '0' + value % 10;
            value /= 10;
        }
        text[at + 5] = ' ';
        at += 6;
    }
    send(text, at);
}

static void add_command(uint32_t number, Command command) { commands[number % 4] = command; }

void command_task(void *argument)
{
    uint8_t number = 0;
    add_command(1, say_version);
    add_command(2, dump_history);
    for (;;) {
        xQueueReceive(&received, &number, portMAX_DELAY);
        Command command = commands[number % 4];
        if (command)
            command();
    }
}
