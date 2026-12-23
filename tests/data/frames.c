/* Functions that use the stack in different ways: small and large, with a
   recursion, a jump table, pointers, jumps instead of calls, and an array
   whose size is only known when it runs. */
typedef __UINT32_TYPE__ u32;
typedef __UINT8_TYPE__ u8;
typedef u32 (*operation)(u32, u32);
#define ALONE __attribute__((noinline))

extern u32 _stack_top;
volatile u32 seed = 7, out;

ALONE u32 leaf(u32 a) { return a * 3 + seed; }
ALONE u32 add(u32 a, u32 b) { return leaf(a) + b; }
ALONE u32 mul(u32 a, u32 b)
{
    volatile u32 t[9];
    t[a & 7] = b;
    return add(t[a & 7], a) * b;
}
ALONE u32 tail(u32 a, u32 b)
{
    out = a;
    return mul(b, a);
}
static const operation operations[4] = {add, mul, tail, add};
ALONE u32 pick(u32 a) { return operations[a & 3](a, seed) + 1; }
ALONE u32 deep(u32 n, u32 a)
{
    u32 x = a ^ n;
    if (n == 0)
        return pick(a);
    x += deep(n - 1, a + 1);
    return x + leaf(x);
}
ALONE u32 choose(u32 a, u32 b)
{
    switch (a & 7) {
    case 0: return add(a, b) + 1;
    case 1: return mul(a, b) + 2;
    case 2: out = b; return leaf(b) + 3;
    case 3: return pick(b) ^ 5;
    case 4: return deep(3, b) + 6;
    default: return a / ((b & 15) + 1) + pick(a);
    }
}
ALONE u32 many(u32 a, u32 b, u32 c, u32 d, u32 e, u32 f)
{
    u32 h = choose(a, b), i = choose(c, d), j = choose(e, f);
    seed = seed * 1103515245 + 12345;
    return h * i + j * a + b * c + d * e + f;
}
ALONE void large(void)
{
    volatile u32 t[200];
    for (u32 i = 0; i < 4; i++)
        t[i * 40] = many(i, seed >> 16, i + 2, seed >> 8, i + 4, 3);
    out = t[80];
}
ALONE u32 variable(u32 n)
{
    volatile u8 b[(n & 31) + 8];
    b[n & 7] = (u8)n;
    return pick(n) + b[n & 7];
}

int main(void)
{
    for (;;) {
        large();
        out += variable(seed);
    }
}

void Reset_Handler(void) { main(); }
void Default_Handler(void)
{
    for (;;) {
    }
}

__attribute__((section(".vectors"), used)) static void (*const vectors[16])(void) = {
    (void (*)(void)) & _stack_top, Reset_Handler, Default_Handler, Default_Handler,
};
