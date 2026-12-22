int a_task(int x);
int b_task(int x);

volatile int sink;

void Reset_Handler(void)
{
    for (;;) {
        sink = a_task(sink);
        sink = b_task(sink);
    }
}
