/* printf and scanf with newlib-nano. The names say what must be found:
   float_ needs _printf_float or _scanf_float, bad_ is never supported,
   ok_ always works, and unknown_ has no fixed format. */
#include <stdarg.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#define ALONE __attribute__((noinline, noclone))

extern char end, _stack_top;
char out[64];
const char *volatile chosen;
volatile int number;
volatile double real;

ALONE void log_text(const char *format, ...)
{
    va_list all;
    va_start(all, format);
    vsnprintf(out, sizeof out, format, all);
    va_end(all);
}
ALONE void log_level(int level, const char *format, ...)
{
    va_list all;
    if (level > number)
        return;
    va_start(all, format);
    vsnprintf(out, sizeof out, format, all);
    va_end(all);
}
ALONE void show(const char *format, int value) { printf(format, value); number++; }

ALONE void float_print(void) { printf("%.2f V\n", real); number++; }
ALONE void float_snprintf(void) { snprintf(out, sizeof out, "x=%d y=%5.1f", number, real); number++; }
ALONE void float_sprintf(void) { sprintf(out, "%g", real); number++; }
ALONE void float_log(void) { log_text("temperature %f\n", real); number++; }
ALONE void float_level(void) { log_level(2, "%e\n", real); number++; }
ALONE void float_scan(void) { float value = 0; sscanf(out, "%f", &value); real = value; }

ALONE void bad_size(void) { printf("%zu bytes\n", (size_t)number); number++; }
ALONE void bad_long(void) { snprintf(out, sizeof out, "%lld", (long long)number); number++; }
ALONE void bad_short(void) { printf("%02hhx\n", (unsigned char)number); number++; }
ALONE void bad_difference(void) { fprintf(stderr, "%td\n", (ptrdiff_t)number); number++; }
ALONE void bad_log(void) { log_text("%s: %llu ms\n", out, (unsigned long long)number); number++; }
ALONE void bad_hex(void) { sprintf(out, "%a", real); number++; }
ALONE void bad_scan(void) { signed char value = 0; sscanf(out, "%hhd", &value); number = value; }
ALONE void bad_scan_long(void) { long long value = 0; sscanf(out, "%lld", &value); number = (int)value; }

ALONE void ok_print(void) { printf("%5d %-3u %08lx %c %s 100%%f\n", number, 2u, 3ul, 'x', out); number++; }
ALONE void ok_text(void) { log_text("zu %%zu %%f\n"); number++; }
ALONE void ok_show(void) { show("%d of 100%%\n", number); number++; }
ALONE void ok_puts(void) { puts("%f %zu"); number++; }
ALONE void ok_scan(void) { int value = 0; sscanf(out, "%d,%*d", &value); number = value; }
ALONE void unknown_format(void) { printf(chosen, number); number++; }

int main(void)
{
    float_print(); float_snprintf(); float_sprintf(); float_log(); float_level(); float_scan();
    bad_size(); bad_long(); bad_short(); bad_difference(); bad_log(); bad_hex(); bad_scan();
    bad_scan_long();
    ok_print(); ok_text(); ok_show(); ok_puts(); ok_scan(); unknown_format();
    return 0;
}

/* What the library asks for */
void *_sbrk(int more)
{
    static char *heap_end = &end;
    char *before = heap_end;
    if (heap_end + more > &_stack_top - 512)
        return (void *)-1;
    heap_end += more;
    return before;
}
void _exit(int code) { for (;;); }
int _close(int file) { return -1; }
int _read(int file, char *to, int size) { return 0; }
int _write(int file, const char *from, int size) { return size; }
int _lseek(int file, int offset, int from) { return 0; }
int _fstat(int file, void *to) { return 0; }
int _isatty(int file) { return 1; }
int _kill(int process, int signal) { return -1; }
int _getpid(void) { return 1; }

void Reset_Handler(void) { main(); for (;;); }
void unused(void) { for (;;); }
__attribute__((section(".vectors"), used)) const void *const vectors[16] = {
    &_stack_top, Reset_Handler, unused, unused,
};
