#include <math.h>
#include <stdio.h>

#define SQUARE(x) ((x) * (x))

static double newton(double a) {
    double x = a;
    while (fabs(SQUARE(x) - a) > 1e-12)
        x = (x + a / x) / 2;
    return x;
}

int main(void) {
    float third = 1.0f / 3;
    double sum = 0;
    for (int i = 1; i <= 100; i++)
        sum += 1.0 / SQUARE((double)i);
    printf("%.9f %.6f\n", newton(2), sum);
    printf("%.4f %d %u\n", third * 3 + 0.5, (int)-2.9, (unsigned)3e9);
    printf("%.3f %.3f\n", pow(2, 0.5), floor(-1.5));
    return 0;
}
