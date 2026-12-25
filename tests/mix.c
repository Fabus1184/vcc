#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define LIMIT 10

struct vec { long x, y, z; };

static int calls;
const char *names[] = { "ada", "grace", "linus" };

static int fib(int n) {
    calls++;
    return n < 2 ? n : fib(n - 1) + fib(n - 2);
}

struct vec scale(struct vec v, int k) {
    struct vec r = { v.x * k, v.y * k, v.z * k };
    return r;
}

int main(int argc, char **argv) {
    int n = argc > 1 ? atoi(argv[1]) : LIMIT;
    struct vec v = scale((struct vec){ 1, -2, 3000000000L }, n);
    int f = fib(n);
    printf("fib(%d) = %d in %d calls\n", n, f, calls);
    printf("%ld %ld %ld\n", v.x, v.y, v.z);
    for (size_t i = 0; i < sizeof names / sizeof *names; i++)
        printf("%s:%zu%c", names[i], strlen(names[i]), i == 2 ? '\n' : ' ');
    return n % 7;
}
