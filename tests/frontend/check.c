/* Prints everything in data.c. Compiled with gcc. */
#include <stdio.h>
#include <string.h>
#include <wchar.h>
struct point { short x; long y; };
struct mixed { char c; double d; struct point p[2]; union { int i; char s[6]; } u; float f; };
struct node { int value; struct node *next; int (*h)(const char *); };
extern int plain, zero, negative, tentative, minus, sparse[10], grid[4][3], *into, *end, *back, *ints, *seen, choice, logic, shifts, unsig, mixed_sign;
extern unsigned char wrapped; extern long big, small, *member; extern unsigned u, colors[4]; extern unsigned long ul, um; extern _Bool yes, no;
extern char letter, high, newline, octal, text[33], fixed[3], padded[8], *pointer, *str_into; extern double d, e, h, from_int, neg, (*fn)(double); extern float f, g;
extern const char *const words[5]; extern wchar_t wide[3]; extern struct mixed m, many[2]; extern unsigned char b[24], an[8], an2[8], pk[5];
extern struct node first, second, *list, **indirect; extern struct point *literal; extern int (*fns[2])(const char *); extern const long numbers[]; extern const int count;
static void bytes(const char *n, const void *p, int size) { printf("%s:", n); for (int i = 0; i < size; i++) printf(" %02x", ((unsigned char *)p)[i]); puts(""); }
static void show(struct mixed *m) { printf("%d %g %d %ld %d %ld %.6s %g\n", m->c, m->d, m->p[0].x, m->p[0].y, m->p[1].x, m->p[1].y, m->u.s, m->f); }
int main(void) {
    printf("%d %d %d %d %d %d %ld %ld %u %lx %lx %d %d\n", plain, zero, negative, tentative, minus, wrapped, big, small, u, ul, um, yes, no);
    printf("%d %d %d %d %a %a %a %a %a %a %a\n", letter, high, newline, octal, d, e, h, from_int, neg, f, g);
    printf("%u %u %u %u | %d %d %d %d %d\n", colors[0], colors[1], colors[2], colors[3], choice, logic, shifts, unsig, mixed_sign);
    bytes("text", text, 33); bytes("fixed", fixed, 3); bytes("padded", padded, 8); bytes("wide", wide, 12);
    bytes("b", b, 24); bytes("an", an, 8); bytes("an2", an2, 8); bytes("pk", pk, 5); bytes("sparse", sparse, 40); bytes("grid", grid, 48);
    for (int i = 0; i < 5; i++) printf("%s ", words[i] ? words[i] : "-");
    printf("%s %s\n", pointer, str_into);
    show(&m); show(&many[0]); show(&many[1]);
    printf("%d %d %d %d %d\n", first.next == &second, second.next == &first, first.h == puts, list == &first, *indirect == list);
    printf("%ld %ld %ld %d %d %ld %d %d %d %g %d %d\n", (long)(into - sparse), (long)(end - sparse), (long)(back - sparse), member == &m.p[1].y, literal->x, literal->y, ints[0], ints[1], ints[2], fn(16), fns[0] == puts && fns[1] == puts, *seen);
    for (int i = 0; i < count; i++) printf("%ld ", numbers[i]);
    puts("");
    return 0;
}
