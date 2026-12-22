// Functions with many kinds of stack frame. tests/external.rs compiles them for
// several processors and compares estimated stack sizes with GCC's own.
#include <stdarg.h>

#define KEEP __attribute__((noinline, used))
volatile int sink;
volatile float fsink;
volatile double dsink;
extern void use(void *);
KEEP void use(void *p) { sink = *(volatile char *)p; }

KEEP int leaf(int a) { return a + 1; }
KEEP int small(int a) { int b[4] = {a, 1, 2, 3}; use(b); return b[a & 3]; }
KEEP int large(int a) { int b[300]; b[a & 255] = a; use(b); return b[1]; }
KEEP int huge(int a) { char b[9000]; b[a & 255] = 1; use(b); return b[1]; }
KEEP int many(int a, int b, int c, int d, int e, int f, int g) {
    int x = leaf(a), y = leaf(b), z = leaf(c), w = leaf(d);
    return x * y + z * w + leaf(e) * leaf(f) + leaf(g) * x;
}
KEEP int passes(int a) { return many(a, 1, 2, 3, 4, 5, a); }
KEEP int variadic(int n, ...) {
    va_list list;
    int sum = 0;
    va_start(list, n);
    while (n-- > 0) sum += va_arg(list, int);
    va_end(list);
    return sum;
}
struct big { int a[6]; };
// Half of `s` arrives in registers and is saved next to the other half.
KEEP int split(int a, int b, struct big s) { use(&s); return s.a[1] + a + b; }
KEEP int calls_split(int a) { struct big s = {{a}}; return split(a, 2, s); }
KEEP int calls_variadic(int a) { return variadic(5, a, 2, 3, 4, 5); }
KEEP float floats(float a, float b) {
    float c = a * b, d = a + b;
    leaf(1);
    fsink = c;
    leaf(2);
    return c * d + a - b;
}
KEEP double doubles(double a, double b) {
    double c = a * b;
    leaf(3);
    dsink = c + a;
    return c / b;
}
KEEP long long wide(long long a, long long b) { return a * b / (b | 1) + leaf(4); }
KEEP int early(int *p, int n) {
    int b[8];
    if (!p) return 0;
    for (int i = 0; i < n; i++) {
        b[i & 7] = p[i];
        if (p[i] < 0) return leaf(i);
        use(b);
    }
    return b[0];
}
KEEP int choose(int a) {
    switch (a) {
    case 0: return leaf(1);
    case 1: return small(2);
    case 2: return large(3);
    case 3: return leaf(9) + leaf(8);
    case 4: return passes(1);
    case 5: return early(&a, 1);
    default: return 0;
    }
}
KEEP int dynamic(int n) { char b[n + 1]; b[0] = 1; use(b); return b[0]; }
KEEP void aligned(void) { int b[4] __attribute__((aligned(32))); use(b); }
KEEP int recursive(int n) { int b[3]; use(b); return n ? recursive(n - 1) + b[0] : 1; }
void *memcpy(void *, const void *, unsigned);
void *memset(void *, int, unsigned);
KEEP int library(int n) { char a[40], b[40]; memset(a, n, 40); memcpy(b, a, 40); use(b); return b[1]; }
KEEP __attribute__((naked)) void no_frame(void) { __asm__("bx lr"); }

int main(void) {
    fsink = floats(1, 2);
    dsink = doubles(1, 2);
    sink = wide(sink, 3) + choose(sink) + calls_variadic(1) + huge(2) + dynamic(3) + recursive(4) + library(5) + calls_split(6);
    aligned();
    no_frame();
    return 0;
}
