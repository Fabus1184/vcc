/* Number crunching: primes, modular powers, big integers, linear equations. */
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define LIMIT 10000

static uint64_t power(uint64_t base, uint64_t exp, uint64_t mod) {
    uint64_t result = 1;
    for (base %= mod; exp; exp >>= 1) {
        if (exp & 1)
            result = result * base % mod;
        base = base * base % mod;
    }
    return result;
}

static int sieve(unsigned char *composite) {
    int count = 0;
    for (int i = 2; i < LIMIT; i++) {
        if (composite[i])
            continue;
        count++;
        for (int j = i * i; j < LIMIT; j += i)
            composite[j] = 1;
    }
    return count;
}

/* Miller-Rabin, exact below 3215031751. */
static int is_prime(uint32_t n) {
    static const uint32_t bases[] = { 2, 3, 5, 7 };
    if (n < 2)
        return 0;
    for (int i = 0; i < 4; i++)
        if (n % bases[i] == 0)
            return n == bases[i];
    uint32_t d = n - 1;
    int twos = 0;
    while (d % 2 == 0) {
        d /= 2;
        twos++;
    }
    for (int i = 0; i < 4; i++) {
        uint64_t x = power(bases[i], d, n);
        if (x == 1 || x == n - 1)
            continue;
        int r = 1;
        for (; r < twos; r++) {
            x = x * x % n;
            if (x == n - 1)
                break;
        }
        if (r == twos)
            return 0;
    }
    return 1;
}

/* n! in base 10^9, lowest digits first. */
static int factorial(uint32_t *digits, int n) {
    int length = 1;
    digits[0] = 1;
    for (int i = 2; i <= n; i++) {
        uint64_t carry = 0;
        for (int k = 0; k < length; k++) {
            carry += (uint64_t)digits[k] * i;
            digits[k] = carry % 1000000000;
            carry /= 1000000000;
        }
        if (carry)
            digits[length++] = carry;
    }
    return length;
}

/* Gaussian elimination with pivoting; the solution ends up in the last column. */
static double solve(double m[3][4]) {
    double det = 1;
    for (int c = 0; c < 3; c++) {
        int best = c;
        for (int r = c + 1; r < 3; r++)
            if (fabs(m[r][c]) > fabs(m[best][c]))
                best = r;
        if (best != c) {
            double row[4];
            memcpy(row, m[c], sizeof row);
            memcpy(m[c], m[best], sizeof row);
            memcpy(m[best], row, sizeof row);
            det = -det;
        }
        det *= m[c][c];
        for (int k = 3; k >= c; k--)
            m[c][k] /= m[c][c];
        for (int r = 0; r < 3; r++) {
            if (r == c)
                continue;
            for (int k = 3; k >= c; k--)
                m[r][k] -= m[r][c] * m[c][k];
        }
    }
    return det;
}

int main(void) {
    static unsigned char composite[LIMIT];
    printf("%d primes below %d\n", sieve(composite), LIMIT);
    int differ = 0;
    for (int i = 2; i < LIMIT; i++)
        differ += is_prime(i) == composite[i];
    printf("%d differences, %d %d\n", differ, is_prime(2147483647), is_prime(3215031749u));
    printf("%llu\n", (unsigned long long)power(3, 1000000006, 1000000007));

    uint32_t digits[20];
    int n = factorial(digits, 50);
    printf("50! = %u", digits[--n]);
    while (n--)
        printf("%09u", digits[n]);
    putchar('\n');

    double m[3][4] = { { 0, 2, 1, 7 }, { 1, -2, -3, -12 }, { -1, 1, 2, 7.5 } };
    double det = solve(m);
    printf("%.3f: %.3f %.3f %.3f\n", det, m[0][3], m[1][3], m[2][3]);
    return 0;
}
