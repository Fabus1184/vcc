#include <stdio.h>

/* How long does this point stay close to zero? */
static int escape(double x, double y) {
    double a = 0, b = 0;
    int n = 0;
    while (n < 39 && a * a + b * b < 4) {
        double t = a * a - b * b + x;
        b = 2 * a * b + y;
        a = t;
        n++;
    }
    return n;
}

int main(void) {
    for (int row = -9; row <= 9; row++) {
        for (int col = -36; col <= 12; col++) {
            int n = escape(col / 18.0, row / 8.0);
            putchar(" .:-=+*%#@"[n / 4]);
        }
        putchar('\n');
    }
    return 0;
}
