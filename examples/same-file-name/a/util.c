/* Large frame. b/util.c has the same file name AND the same function name. */
__attribute__((noinline)) static int work(int x)
{
    volatile char buffer[200];

    buffer[x & 7] = (char)(x);
    return buffer[1];
}

int a_task(int x)
{
    return work(x) + 1;
}
