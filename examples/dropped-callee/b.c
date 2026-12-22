/* An unrelated global work() that keeps its plain name. */
__attribute__((noinline)) int work(int x)
{
    volatile char buffer[16];

    buffer[x & 7] = (char)(x);
    return buffer[1];
}

int b_task(int x)
{
    return work(x) + 1;
}
