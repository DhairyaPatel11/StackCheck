/* Telemetry module: a DIFFERENT file-local process() with a small frame.
 * Legal C: `static` gives each one internal linkage. */

__attribute__((noinline)) static unsigned process(unsigned value)
{
    volatile unsigned char frame[32];
    unsigned i;
    unsigned sum = 0;

    for (i = 0; i < sizeof frame; ++i) {
        frame[i] = (unsigned char)(value ^ i);
    }
    for (i = 0; i < sizeof frame; ++i) {
        sum += frame[i];
    }
    return sum;
}

unsigned telemetry_task(unsigned value)
{
    return process(value) + 2u;
}
