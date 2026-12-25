/* Global data only, so vcc compiles it without the model. check.c prints it. */
#include <stddef.h>
#include <stdint.h>
#include <limits.h>
#include <stdio.h>
#include <math.h>

enum color { RED, GREEN = 5, BLUE, LAST = BLUE + 2, MINUS = -3 };
struct point { short x; long y; };
struct mixed { char c; double d; struct point p[2]; union { int i; char s[6]; } u; float f; };
struct bits { unsigned a : 3, b : 7; int c : 5; unsigned long d : 40; char e; unsigned : 0; unsigned g : 1; };
struct anon { int tag; union { struct { short lo, hi; }; int whole; }; char tail[]; };
struct __attribute__((packed)) packed { char c; int i; };
struct aligned { _Alignas(32) char c; };
typedef int (*handler)(const char *);
struct node { int value; struct node *next; handler h; };
extern struct node second;

int plain = 42, zero, negative = -7;
int tentative; int tentative;
unsigned char wrapped = 300 - 1;
long big = 1L << 40, small = LONG_MIN;
unsigned u = -1; unsigned long ul = -1u, um = ~0ul;
_Bool yes = 0.5, no = 0;
char letter = 'A' + 1, high = '\xff', newline = '\n', octal = '\101';
double d = 1.0 / 3, e = 1e-300, h = 0x1.8p3, from_int = 7 / 2, neg = -0.0;
float f = 0.1f, g = 1 / 3.0;
enum color colors[] = { RED, GREEN, BLUE, LAST };
int minus = MINUS;
char text[] = "tab\t\"quote\" \\ \0 inside" " joined", fixed[3] = "abc", padded[8] = "ab", *pointer = "literal";
const char *const words[] = { "one", "two", [4] = "five" };
wchar_t wide[] = L"wé";
int sparse[10] = { 1, [5] = 6, 7, [2] = 3 }, grid[][3] = { { 1, 2 }, { 3 }, 4, 5, 6, 7 };
struct mixed m = { 'x', 2.5, { { 1, 2 }, 3, 4 }, { .s = "hello" }, 1.5f }, many[2] = { [1].p[1].y = 9, [0] = { .f = 2, .c = 'q' } };
struct bits b = { 5, 100, -3, 1234567890123, 'e', 1 };
struct anon an = { 1, { { 2, 3 } } }, an2 = { .hi = 4, .tag = 5 };
struct packed pk = { 1, 0x01020304 };
struct node first = { 1, &second, puts }, second = { 2, &first, 0 }, *list = &first, **indirect = &list;
int *into = &sparse[3], *end = sparse + 10, *back = &sparse[9] - 2; long *member = &m.p[1].y; char *str_into = "offset" + 3;
struct point *literal = &(struct point){ 7, 8 }; int *ints = (int[]){ 1, 2, 3 };
double (*fn)(double) = sqrt; int (*fns[2])(const char *) = { puts, &puts };
static int hidden = 99; int *seen = &hidden;
int choice = sizeof(int) == 4 ? 10 : 20, logic = (3 > 2 && 1 != 1) || !0, shifts = (-16 >> 2) + (1 << 4) % 7, unsig = -1 > 0u, mixed_sign = -1 < 0l;

const long numbers[] = {
    sizeof(struct mixed), offsetof(struct mixed, u), offsetof(struct mixed, p[1].y), _Alignof(struct mixed), sizeof(struct bits), sizeof(struct anon), offsetof(struct anon, tail),
    sizeof(struct packed), sizeof(struct aligned), sizeof(enum color), sizeof text, sizeof(char[3][5]), sizeof(int *[4]), sizeof(int (*)[4]), sizeof 'a', sizeof(1 ? 1 : 2.0), sizeof("abc" "d"), sizeof grid,
    sizeof(size_t), sizeof(long double), INT_MAX, UINT_MAX, CHAR_MIN, INT32_MIN, UINT64_MAX, BLUE,
    _Generic(1.0f, double: 1, float: 2, default: 3), _Generic(&plain, int *: 1, default: 2), (char)200, (unsigned char)-1, (int)3.99, (long)1e10, 7u / 2, -7 / 2, -7 % 3, 1 ? 2 : 3, 0x7fffffff + 0L, 4294967295, 0xffffffff, 010, 0b101
};
const int count = sizeof numbers / sizeof *numbers;
_Static_assert(sizeof(struct point) == 16, "layout");
