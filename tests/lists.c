#include <stdio.h>
#include <stdlib.h>
#include <string.h>

struct node { int value; struct node *next; };

static int by_value(const void *a, const void *b) {
    int x = *(const int *)a, y = *(const int *)b;
    return (x > y) - (x < y);
}

static struct node *push(struct node *head, int value) {
    struct node *n = malloc(sizeof *n);
    if (!n) exit(1);
    n->value = value;
    n->next = head;
    return n;
}

int main(void) {
    int data[] = { 42, -7, 19, 0, 1000000, -300 };
    int count = sizeof data / sizeof data[0];
    qsort(data, count, sizeof data[0], by_value);
    struct node *head = NULL;
    for (int i = 0; i < count; i++)
        head = push(head, data[i]);
    char line[128] = "";
    while (head) {
        struct node *next = head->next;
        char word[16];
        snprintf(word, sizeof word, "%d ", head->value);
        strcat(line, word);
        free(head);
        head = next;
    }
    fprintf(stdout, "%s\n", line);
    return 0;
}
