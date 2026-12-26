/* Small frame. Some reports ignore the directory, so this can replace a/util.c. */
__attribute__((noinline)) static int work(int x)
{
    volatile char buffer[16];

    buffer[x & 7] = (char)(x);
    return buffer[1];
}

int b_task(int x)
{
    return work(x) + 1;
}
