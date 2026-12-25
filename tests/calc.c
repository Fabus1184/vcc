/* A small calculator with variables: lexer, parser, hash table, varargs, callbacks. */
#include <ctype.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define BUCKETS 8

enum kind { NUM, NAME, OP, END };

struct token {
    enum kind kind;
    union { long num; char name[12]; char op; };
};

struct var {
    struct var *next;
    char name[12];
    long value;
    struct { unsigned reads : 4, writes : 4; } uses;
};

typedef long (*binop)(long, long);

static struct var *table[BUCKETS];
static const char *input;
static struct token tok;
static int errors;

static long add(long a, long b) { return a + b; }
static long sub(long a, long b) { return a - b; }
static long mul(long a, long b) { return a * b; }
static long quot(long a, long b) { return b ? a / b : 0; }

static const struct { char op; int prec; binop fn; } ops[] = {
    { '+', 1, add }, { '-', 1, sub }, { '*', 2, mul }, { '/', 2, quot },
};

static void fail(const char *fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    printf("error: ");
    vprintf(fmt, ap);
    putchar('\n');
    va_end(ap);
    errors++;
}

static unsigned hash(const char *s) {
    unsigned h = 5381;
    while (*s)
        h = h * 33 ^ (unsigned char)*s++;
    return h % BUCKETS;
}

static struct var *find(const char *name, bool create) {
    struct var **slot = &table[hash(name)];
    for (struct var *v = *slot; v; v = v->next)
        if (!strcmp(v->name, name))
            return v;
    if (!create)
        return NULL;
    struct var *v = calloc(1, sizeof *v);
    strncpy(v->name, name, sizeof v->name - 1);
    v->next = *slot;
    return *slot = v;
}

static struct token next(void) {
    struct token t = { .kind = END };
    while (isspace((unsigned char)*input))
        input++;
    if (isdigit((unsigned char)*input)) {
        t.kind = NUM;
        t.num = strtol(input, (char **)&input, 0);
    } else if (isalpha((unsigned char)*input)) {
        size_t n = 0;
        t.kind = NAME;
        while (isalnum((unsigned char)*input)) {
            if (n < sizeof t.name - 1)
                t.name[n++] = *input;
            input++;
        }
        t.name[n] = '\0';
    } else if (*input) {
        t.kind = OP;
        t.op = *input++;
    }
    return t;
}

static long expression(int min);

static long atom(void) {
    struct token t = tok;
    tok = next();
    if (t.kind == NUM)
        return t.num;
    if (t.kind == NAME) {
        struct var *v = find(t.name, false);
        if (!v) {
            fail("no variable '%s' (%d so far)", t.name, errors);
            return 0;
        }
        v->uses.reads++;
        return v->value;
    }
    if (t.kind == OP && t.op == '-')
        return -atom();
    if (t.kind == OP && t.op == '(') {
        long r = expression(0);
        if (tok.kind != OP || tok.op != ')')
            fail("missing )");
        else
            tok = next();
        return r;
    }
    fail("unexpected %s", t.kind == END ? "end" : "operator");
    return 0;
}

static long expression(int min) {
    long left = atom();
    while (tok.kind == OP) {
        size_t i;
        for (i = 0; i < sizeof ops / sizeof *ops; i++)
            if (ops[i].op == tok.op)
                break;
        if (i == sizeof ops / sizeof *ops || ops[i].prec <= min)
            break;
        tok = next();
        left = ops[i].fn(left, expression(ops[i].prec));
    }
    return left;
}

static void line(const char *s) {
    char name[12] = "ans";
    const char *eq = strchr(s, '=');
    if (eq) {
        sscanf(s, "%11[a-z0-9]", name);
        s = eq + 1;
    }
    input = s;
    tok = next();
    long v = expression(0);
    struct var *var = find(name, true);
    var->value = v;
    var->uses.writes++;
    printf("%s = %ld\n", name, v);
}

static int by_name(const void *a, const void *b) {
    return strcmp((*(struct var *const *)a)->name, (*(struct var *const *)b)->name);
}

int main(void) {
    static const char *const program[] = {
        "x = 6 * 7", "y = (x - 2) / 4 - 0x10", "1 + 2 * 3 - 4 - 5", "ans * -(y + 1)", "z + 1",
        "big = 4000000000 * 3", "(1 + 2", "x = x + x * 100", "",
    };
    for (const char *const *p = program; **p; p++)
        line(*p);

    struct var *all[32];
    int n = 0;
    for (int i = 0; i < BUCKETS; i++)
        for (struct var *v = table[i]; v; v = v->next)
            all[n++] = v;
    qsort(all, n, sizeof *all, by_name);
    for (int i = 0; i < n; i++) {
        printf("%-4s %12ld  %u reads, %u writes\n", all[i]->name, all[i]->value, all[i]->uses.reads, all[i]->uses.writes);
        free(all[i]);
    }
    return errors;
}
