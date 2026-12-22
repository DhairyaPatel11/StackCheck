/* Sensor module: a file-local process() with a LARGE stack frame. */

__attribute__((noinline)) static unsigned process(unsigned sample)
{
    volatile unsigned char window[192];
    unsigned i;
    unsigned sum = 0;

    for (i = 0; i < sizeof window; ++i) {
        window[i] = (unsigned char)(sample + i);
    }
    for (i = 0; i < sizeof window; ++i) {
        sum += window[i];
    }
    return sum;
}

unsigned sensor_task(unsigned sample)
{
    return process(sample) + 1u;
}
