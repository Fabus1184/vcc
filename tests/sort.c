/* Four sorting algorithms that have to agree. */
#include <stdio.h>
#include <string.h>

#define N 500

static unsigned seed = 1;

static int random_number(void) {
    seed = seed * 1103515245 + 12345;
    return (int)(seed >> 16) % 2000 - 1000;
}

static void insertion(int *a, int n) {
    for (int i = 1; i < n; i++) {
        int x = a[i], j = i;
        for (; j > 0 && a[j - 1] > x; j--)
            a[j] = a[j - 1];
        a[j] = x;
    }
}

static void quick(int *a, int lo, int hi) {
    int i = lo, j = hi, pivot = a[lo + (hi - lo) / 2];
    while (i <= j) {
        while (a[i] < pivot)
            i++;
        while (a[j] > pivot)
            j--;
        if (i <= j) {
            int t = a[i];
            a[i++] = a[j];
            a[j--] = t;
        }
    }
    if (lo < j)
        quick(a, lo, j);
    if (i < hi)
        quick(a, i, hi);
}

static void merge(int *a, int n, int *tmp) {
    if (n < 2)
        return;
    int half = n / 2, i = 0, j = half, k = 0;
    merge(a, half, tmp);
    merge(a + half, n - half, tmp);
    while (i < half || j < n)
        tmp[k++] = j == n || (i < half && a[i] <= a[j]) ? a[i++] : a[j++];
    memcpy(a, tmp, n * sizeof *a);
}

static void sift(int *a, int root, int n) {
    for (int child; (child = 2 * root + 1) < n; root = child) {
        if (child + 1 < n && a[child + 1] > a[child])
            child++;
        if (a[root] >= a[child])
            return;
        int t = a[root];
        a[root] = a[child];
        a[child] = t;
    }
}

static void heap(int *a, int n) {
    for (int i = n / 2 - 1; i >= 0; i--)
        sift(a, i, n);
    for (int end = n - 1; end > 0; end--) {
        int t = a[0];
        a[0] = a[end];
        a[end] = t;
        sift(a, 0, end);
    }
}

int main(void) {
    static int input[N], want[N], a[N], tmp[N];
    for (int i = 0; i < N; i++)
        input[i] = random_number();
    memcpy(want, input, sizeof want);
    insertion(want, N);
    for (int i = 1; i < N; i++)
        if (want[i - 1] > want[i])
            printf("out of order at %d\n", i);
    printf("%d %d %d\n", want[0], want[N / 2], want[N - 1]);

    memcpy(a, input, sizeof a);
    quick(a, 0, N - 1);
    printf("quick: %s\n", memcmp(a, want, sizeof a) ? "wrong" : "ok");
    memcpy(a, input, sizeof a);
    merge(a, N, tmp);
    printf("merge: %s\n", memcmp(a, want, sizeof a) ? "wrong" : "ok");
    memcpy(a, input, sizeof a);
    heap(a, N);
    printf("heap: %s\n", memcmp(a, want, sizeof a) ? "wrong" : "ok");
    return 0;
}
