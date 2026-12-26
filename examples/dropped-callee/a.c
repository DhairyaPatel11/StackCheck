/* At -O2 GCC specialises this into work.constprop.0, which some reports give no size. */
__attribute__((noinline)) static int work(int x, int k)
{
    volatile char buffer[200];

    buffer[x & 7] = (char)(x + k);
    return buffer[1];
}

int a_task(int x)
{
    return work(x, 5) + work(x + 1, 5);
}
