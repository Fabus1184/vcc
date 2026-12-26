#include <float.h>
#include <math.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>

struct wide { int n; long double x; char c; };
union bits { long double f; unsigned long u[2]; };

static long double third = 0.1L, negative = -3.14159265358979323846264338327950288L, whole = 18446744073709551615u;
static long double table[] = {1, 2.5, 1e4000L, 0x1.8p-3L, LDBL_MAX, LDBL_MIN, LDBL_EPSILON, LDBL_TRUE_MIN, 0.1, 0.1f};
static double narrow = 0.1L;
static float tiny = 16777217.0L;
static int cut = (int)-7.9L, truth = !0.1L, less = 0.1L < 0.1;

static long double sum(int n, ...) {
    va_list l;
    va_start(l, n);
    long double s = 0;
    for (int i = 0; i < n; i++)
        s += i % 2 ? va_arg(l, int) : va_arg(l, long double);
    va_end(l);
    return s;
}

static long double mixed(int a, long double b, double c, struct wide w, float d, long double e) {
    return a - b * c / w.x + w.n - d + -e;
}

static struct wide make(long double x) {
    struct wide w = {3, x, 'c'};
    w.x *= 2;
    return w;
}

static void show(long double x) {
    union bits u = {0};
    u.f = x;
    printf("%016lx %04lx %.20Lg\n", u.u[0], u.u[1] & 0xffff, x);
}

int main(void) {
    show(third), show(negative), show(whole);
    for (unsigned i = 0; i < sizeof table / sizeof *table; i++)
        show(table[i]);
    printf("%.17g %.9g %d %d %d\n", narrow, tiny, cut, truth, less);
    show(sum(5, 0.1L, 2, 0.3L, 4, 1e-30L));
    struct wide w = make(1.7L);
    show(mixed(1, 2.5L, 3.5, w, 4.5f, 1 / 3.0L));
    printf("%d %.18Lf %c %.18Lf %d %Lg %d\n", w.n, w.x, w.c, third, 5, 1.5L, 6);
    unsigned long big = 0xfffffffffffffc01;
    unsigned int half = 3000000000u;
    long double x = big, y = half;
    show(x), show(y), show(-x);
    printf("%lu %u %d %ld %f %f\n", (unsigned long)x, (unsigned)y, (int)-y / 2, (long)(y * 3), (double)x, (float)y);
    printf("%d %d %d %d %d\n", x > y, x == y, x != x, y <= x, x ? 1 : 2);
    x++, y -= 0.5, --x;
    show(x), show(y), show(strtold("1.1", NULL)), show(sqrtl(2)), show(y < 0 ? y : 7);
    return third == 0.1L;
}
