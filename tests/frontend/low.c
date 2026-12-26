/* Everything the low-level C has to spell out. The same output from gcc before and after. */
#include <stdarg.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef unsigned char byte;
struct in { short s; double d[2]; };
struct node { int val; struct node *next; union { long num; struct { char *a, *b; }; char raw[9]; }; struct in in[3]; int (*op)(int, int); };
struct two { double d; int i; };
struct small { char c[3]; };
struct big { long a[5]; };
struct floats { float x, y, z; };
struct bf { int a : 3; unsigned b : 5; unsigned c : 24; int full : 32; long wide : 40; unsigned long top : 24; _Bool flag : 1; byte tiny : 2; };
union num { int i; float f; byte b[8]; };
enum color { RED = 7, BLUE };

static int calls;
int table[4] = { 1, 2, 3, 4 };
struct node head = { 5, 0, { 77 } };
struct node *heads[2] = { &head, 0 };
const char *names[] = { "zero", "one", "two" };
double grid[2][3] = { { 1, 2, 3 }, { 4, 5, 6 } };
volatile int hits;

static int add(int a, int b) { return a + b; }
long old(char, const byte *, int (*)(int, int), long);
long old(c, v, f, n) char c; const byte v[]; int f(int, int); register long n; { return f(c, v[1]) * n; }
int older(a, b) { return a - b; }
static int count(void) { static int n = 10; return n++ + ++calls; }
static struct two mk2(double d, int i) { struct two t = { d, i }; return t; }
static struct big mkbig(long x) { struct big b = { { x, x * 2 } }; b.a[4] = -x; return b; }
static struct small mks(char c) { return (struct small){ { c, c + 1, c + 2 } }; }
static struct floats mkf(float f) { struct floats r = { f, f / 2, .z = f * 3 }; return r; }
static double take(struct two t, struct big b, struct small s, struct floats f, int last) { t.i += last; b.a[0]++; return t.d + t.i + b.a[0] + b.a[4] + s.c[1] + f.x + f.y + f.z; }
static long sum(int n, ...) {
    va_list ap, aq;
    long s = 0;
    va_start(ap, n);
    va_copy(aq, ap);
    while (n--) s += va_arg(ap, int);
    s += va_arg(ap, double) * 10;
    s += strlen(va_arg(ap, char *));
    s += va_arg(ap, struct two).i;
    s += va_arg(aq, int);
    va_end(ap);
    return s;
}

static void pointers(void) {
    struct node n[3] = { [1] = { .val = 3, .in[2].d[1] = 2.5, .op = add }, [2].next = &n[1] };
    struct node *p = n, *q;
    int i = 2;
    unsigned u = 1;
    q = p++;
    printf("%d %d ", (int)(p - n), (int)(p - q));
    printf("%d %g %d ", p->val, p->in[i].d[u], p->op(3, 4) + (*p->op)(1, 2));
    printf("%d ", (p++)->val);
    printf("%d ", p->next->val); printf("%d ", (--p)->val);
    p += i - 1; p -= 1;
    p[-1].in[i - 1].s = 'x'; ++p[0].in[1].s;
    n[0].in[1].d[0]++;
    printf("%c %d %g ", n->in[1].s, n[1].in[1].s, n[0].in[1].d[0]);
    char *s = "hello", **pp = &s, buf[8] = "ab", *w[] = { "x", buf, s };
    printf("%c", *s++); printf("%c%s ", *++s, w[2] + i); printf("%s ", *pp);
    *buf = 'q'; buf[u] += 2; (*pp)--;
    printf("%s %s %s %d ", buf, s, w[1], (int)sizeof buf);
    int g[2][3] = { { 1 }, { 2, 3 } }, (*row)[3] = g;
    row++;
    printf("%d %d %d %d ", row[0][1] + (*row)[0], *g[1], g[i - 1][u], (int)(&g[1][2] - &g[0][1]));
    long off = (char *)&n[2].in[1].d[1] - (char *)n;
    printf("%ld %zu %d ", off, offsetof(struct node, in[2].d), (int)((long *)&n[2] - (long *)n));
    int *ip = (int *)((char *)table + 4), *end = table + 4;
    for (int *t = table; t < end; t += 2) printf("%d", *t);
    printf(" %d %d %d %d ", ip[i], *(ip - 1), 1[ip], (int)(end - ip));
    void *v = ip; v = (char *)v + 4;
    printf("%d %d %s ", *(int *)v, heads[0]->val, heads[1] ? "set" : "null");
    printf("%g %g %s\n", grid[1][i], *(*(grid + 1) + u), names[i] + 1);
}

static void bits(void) {
    struct bf b = { -1, 17, 0xabcdef, -5, -3, 9, 1, 2 }, *p = &b, two[2] = { b };
    printf("%d %d %d %d %ld %lu %d %d ", b.a, b.b, b.c, b.full, (long)b.wide, (unsigned long)b.top, b.flag, b.tiny);
    p->a = 3; p->a++; b.b += 20; b.c >>= 4; b.wide = 1l << 38; b.wide *= 2; b.flag = 0x100; b.tiny--; b.top = ~0ul;
    int old = b.b++, new = --b.a, both = (b.b = 40);
    p = two; p++->a = 2; p->b = p[-1].b - 1;
    printf("%d %d %d %ld %lu %d %d %d %d %d %d %d %d\n", b.a, b.b, b.c, (long)b.wide, (unsigned long)b.top, b.flag, b.tiny, old, new, both, two[0].a, p->b, b.b - 60 < 0);
}

static void numbers(void) {
    int neg = -7; unsigned u = 3; char c = 120; byte y = 250; short h = -2; long l = -1; unsigned long ul = 5; float f = 2.7f; double d = -2.5;
    printf("%d %d %u %d %d ", neg / 2, neg % 3, neg / u, neg >> 1, (unsigned)neg >> 28);
    printf("%d %d %d %d ", neg < u, l < ul, l < u, h < y);
    c += 10; y += 10; h *= 3; u -= 5; u /= 2; ul >>= 1; l <<= 3; neg /= 2.0; f += 1; d *= f; y <<= 1; u %= 1000;
    printf("%d %d %d %u %lu %ld %d %g %g ", c, y, h, u, ul, l, neg, f, d);
    _Bool t = 0.3, z = &u; t += 5; z = !z;
    printf("%d %d %d %d ", t, z, (_Bool)256, (int)(byte)300);
    printf("%d %d %d ", (char)200, (short)70000, (int)(signed char)(neg + 131));
    printf("%u %d %ld %d ", ~0u, -(-3), -2147483647 - 1l, 'a' + BLUE);
    printf("%g %g %g %g ", 1 / 3.0, (float)0.1 + 0, 1.0f / 3, u * 1.5 + 2);
    printf("%d %d %d ", (int)3.99, (int)f, (unsigned char)d);
    printf("%g %lu ", (double)ul, (unsigned long)3e9);
    printf("%d %d %d ", u ? neg : 2, (neg, 5) + 1, neg == -3 ? RED : BLUE);
    printf("%g %d %d\n", neg ? 1 : 2.5, neg ?: 9, 0 ?: neg);
    int x = 1; x = x + 1 & 3 | x << 2 ^ 1; x = (x = 5, x + 1) * 2 - (3 - (2 - 1)) - -x;
    printf("%d %d %d\n", x, !x == 0 && !!x, 0x10 | 1 << 2 & 5);
}

static void structs(void) {
    struct two a = mk2(1.5, 2), b, c[2] = { a, mk2(9, 9) }, *p = c;
    b = a; b.i = 40; a = b = c[1]; *p++ = b; p->d++;
    struct big big = mkbig(3), other; other = mkbig(mkbig(2).a[1]); big.a[3] = other.a[4];
    printf("%g %d %g %ld %ld %d ", a.d, b.i, c[1].d, big.a[3], mkbig(8).a[1], mks('k').c[2]);
    printf("%g ", take(calls ? mk2(1, 2) : a, big, mks('a'), mkf(2), 100));
    printf("%ld ", sum(3, 1, 2, 3, 1.5, "four", a));
    union num n = { .f = 1 }; n.b[0]++; union num m = n;
    printf("%x %d %g ", n.i, m.b[3], (&(struct two){ .d = 8 })->d);
    struct node *np = &(struct node){ .val = 1, .b = "bee" }; np->next = np;
    printf("%s %d %d ", np->next->next->b, np->num == 0, np->raw[1]);
    head.in[1].d[1] = 6; *(&head.in[1].d[1]) += .5; heads[0]->raw[2] = 1;
    printf("%g %ld\n", heads[0]->in[1].d[1], head.num);
}

static int control(int n) {
    int x = 0, r = 0;
    for (int i = 0, x = 5; i < x; i++, x--) { int x = i; if (x == 1) continue; r += x; }
    do { r++; if (r > 100) goto out; } while (--n > 0);
    switch (r & 7) { case 0: r = 1; case 1 ... 2: r += 2; break; case RED: { int x = 4; r *= x; } default: r += 1000; }
    if (r > 5000) r = 1; else if (r & 1) r += 2; else r += 4;
    while (x < 3) if (x++ == 1) break;
    for (;;) { if (x++ > 6) break; }
    r += ({ int t = r; while (t > 10) t /= 2; t; });
    hits = r; hits++; hits += 2; (void)hits; count(); (void)count();
out:
    return r * 10 + x + hits + count() + (n || count()) + (n && count());
}
static void nothing(void) { return (void)count(); }
static int cmp(const void *a, const void *b) { const struct two *x = a, *y = b; return (x->i > y->i) - (x->i < y->i); }

int main(int argc, char **argv) {
    byte olds[] = { 3, 4 };
    printf("%ld %d\n", old(5, olds, add, 1L << 33), older(9, 4));
    pointers(); bits(); numbers(); structs(); nothing();
    int (*fp[2])(int, int) = { add, *add };
    struct two s[4] = { { 1, 4 }, { 2, 2 }, { 3, 3 }, { 4, 1 } };
    qsort(s, 4, sizeof *s, cmp);
    printf("%d %d %d %g %s %d %d\n", control(3), control(200), fp[1](2, 3), s[0].d, __func__, argc, argv[argc] == NULL);
    char empty[4] = "", exact[3] = "abc", many[300] = { 1 }; int zeros[50] = { 0 };
    printf("%d %.3s %d %d %d\n", empty[2], exact, many[0] + many[299], zeros[49], calls);
    return 0;
}
