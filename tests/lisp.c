/* A small Lisp: reader, evaluator with closures, tail calls, printer. */
#include <ctype.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

enum type { NIL, INT, SYMBOL, PAIR, BUILTIN, LAMBDA };

struct value {
    enum type type;
    union {
        long num;
        char *name;
        struct { struct value *car, *cdr; };
        struct value *(*fn)(struct value *args);
        struct { struct value *params, *body, *env; };
    };
};
typedef struct value *V;

static struct value nil_value = { NIL };
#define nil (&nil_value)

static V symbols = nil, globals = nil;
static V sym_quote, sym_if, sym_define, sym_lambda, sym_let, sym_t;
static const char *in;
static int errors;

static V eval(V x, V env);

static V make(enum type type) {
    V v = calloc(1, sizeof *v);
    if (!v)
        abort();
    v->type = type;
    return v;
}

static V number(long n) {
    V v = make(INT);
    v->num = n;
    return v;
}

static V cons(V a, V b) {
    V v = make(PAIR);
    v->car = a;
    v->cdr = b;
    return v;
}

static V car(V v) { return v->type == PAIR ? v->car : nil; }
static V cdr(V v) { return v->type == PAIR ? v->cdr : nil; }

static V intern(const char *s, size_t n) {
    for (V l = symbols; l != nil; l = l->cdr)
        if (strlen(l->car->name) == n && !memcmp(l->car->name, s, n))
            return l->car;
    V v = make(SYMBOL);
    v->name = malloc(n + 1);
    memcpy(v->name, s, n);
    v->name[n] = '\0';
    symbols = cons(v, symbols);
    return v;
}

static V error(const char *what, const char *name) {
    printf("error: %s %s\n", what, name);
    errors++;
    return nil;
}

/* ----- reader ----- */

static void skip(void) {
    while (isspace((unsigned char)*in) || *in == ';') {
        if (*in == ';')
            while (*in && *in != '\n')
                in++;
        else
            in++;
    }
}

static V read_value(void);

static V read_list(void) {
    V head = nil, *tail = &head;
    for (;;) {
        skip();
        if (!*in)
            return error("missing", ")");
        if (*in == ')') {
            in++;
            return head;
        }
        V item = read_value();
        *tail = cons(item, nil);
        tail = &(*tail)->cdr;
    }
}

static V read_value(void) {
    skip();
    if (*in == '(') {
        in++;
        return read_list();
    }
    if (*in == '\'') {
        in++;
        return cons(sym_quote, cons(read_value(), nil));
    }
    const char *start = in;
    while (*in && !isspace((unsigned char)*in) && !strchr("();'", *in))
        in++;
    char *end;
    long n = strtol(start, &end, 10);
    if (end == in && end != start)
        return number(n);
    return intern(start, in - start);
}

/* ----- printer ----- */

static void print(V v) {
    switch (v->type) {
    case NIL: printf("()"); break;
    case INT: printf("%ld", v->num); break;
    case SYMBOL: printf("%s", v->name); break;
    case BUILTIN: printf("<builtin>"); break;
    case LAMBDA: printf("<lambda>"); break;
    case PAIR:
        putchar('(');
        for (; v->type == PAIR; v = v->cdr) {
            print(v->car);
            if (v->cdr->type == PAIR)
                putchar(' ');
        }
        if (v != nil) {
            printf(" . ");
            print(v);
        }
        putchar(')');
    }
}

/* ----- evaluator ----- */

static V assoc(V key, V list) {
    for (; list != nil; list = list->cdr)
        if (list->car->car == key)
            return list->car;
    return nil;
}

static V lookup(V name, V env) {
    V found = assoc(name, env);
    if (found == nil)
        found = assoc(name, globals);
    return found == nil ? error("unbound", name->name) : found->cdr;
}

static V eval_list(V l, V env) {
    if (l == nil)
        return nil;
    V first = eval(car(l), env);
    return cons(first, eval_list(cdr(l), env));
}

static V bind(V params, V args, V env) {
    for (; params->type == PAIR; params = params->cdr, args = cdr(args))
        env = cons(cons(params->car, car(args)), env);
    return params == nil ? env : cons(cons(params, args), env);
}

static V lambda(V params, V body, V env) {
    V f = make(LAMBDA);
    f->params = params;
    f->body = body;
    f->env = env;
    return f;
}

static V eval(V x, V env) {
    for (;;) {
        if (x->type == SYMBOL)
            return x == sym_t ? x : lookup(x, env);
        if (x->type != PAIR)
            return x;
        V op = x->car, args = x->cdr;
        if (op == sym_quote)
            return car(args);
        if (op == sym_if) {
            x = eval(car(args), env) != nil ? car(cdr(args)) : car(cdr(cdr(args)));
            continue;
        }
        if (op == sym_lambda)
            return lambda(car(args), car(cdr(args)), env);
        if (op == sym_define) {
            V cell = cons(car(args), nil);
            globals = cons(cell, globals);
            cell->cdr = eval(car(cdr(args)), env);
            return car(args);
        }
        if (op == sym_let) {
            V inner = env;
            for (V b = car(args); b != nil; b = cdr(b))
                inner = cons(cons(car(car(b)), eval(car(cdr(car(b))), inner)), inner);
            x = car(cdr(args));
            env = inner;
            continue;
        }
        V f = eval(op, env);
        args = eval_list(args, env);
        if (f->type == BUILTIN)
            return f->fn(args);
        if (f->type != LAMBDA)
            return error("cannot call", op->type == SYMBOL ? op->name : "this");
        x = f->body;
        env = bind(f->params, args, f->env);
    }
}

/* ----- builtins ----- */

static V truth(int b) { return b ? sym_t : nil; }
static V b_add(V a) { long r = 0; for (; a != nil; a = a->cdr) r += a->car->num; return number(r); }
static V b_mul(V a) { long r = 1; for (; a != nil; a = a->cdr) r *= a->car->num; return number(r); }
static V b_sub(V a) {
    long r = car(a)->num;
    if (cdr(a) == nil)
        return number(-r);
    for (a = cdr(a); a != nil; a = cdr(a))
        r -= car(a)->num;
    return number(r);
}
static V b_mod(V a) {
    long d = car(cdr(a))->num;
    return d ? number(car(a)->num % d) : error("division by", "zero");
}
static V b_less(V a) { return truth(car(a)->num < car(cdr(a))->num); }
static V b_eq(V a) {
    V x = car(a), y = car(cdr(a));
    return truth(x == y || (x->type == INT && y->type == INT && x->num == y->num));
}
static V b_cons(V a) { return cons(car(a), car(cdr(a))); }
static V b_car(V a) { return car(car(a)); }
static V b_cdr(V a) { return cdr(car(a)); }
static V b_list(V a) { return a; }
static V b_null(V a) { return truth(car(a) == nil); }

static const struct { const char *name; V (*fn)(V); } builtins[] = {
    { "+", b_add }, { "*", b_mul }, { "-", b_sub }, { "mod", b_mod }, { "<", b_less }, { "=", b_eq },
    { "cons", b_cons }, { "car", b_car }, { "cdr", b_cdr }, { "list", b_list }, { "null", b_null },
};

static void setup(void) {
    sym_quote = intern("quote", 5);
    sym_if = intern("if", 2);
    sym_define = intern("define", 6);
    sym_lambda = intern("lambda", 6);
    sym_let = intern("let", 3);
    sym_t = intern("t", 1);
    for (size_t i = 0; i < sizeof builtins / sizeof *builtins; i++) {
        V f = make(BUILTIN);
        f->fn = builtins[i].fn;
        globals = cons(cons(intern(builtins[i].name, strlen(builtins[i].name)), f), globals);
    }
}

static const char program[] =
    "(+ 1 2 (* 3 4) (- 5))  '(a (b . c) 7)  (car '(x y))  car\n"
    "(define fact (lambda (n) (if (< n 2) 1 (* n (fact (- n 1))))))\n"
    "(fact 20)\n"
    "(define map (lambda (f l) (if (null l) () (cons (f (car l)) (map f (cdr l))))))\n"
    "(define range (lambda (a b) (if (< a b) (cons a (range (+ a 1) b)) ())))\n"
    "(map (lambda (x) (* x x)) (range 0 12)) ; closures\n"
    "(define adder (lambda (n) (lambda (x) (+ x n))))\n"
    "(map (adder 100) '(1 2 3))  ((lambda all all) 1 2 3)\n"
    "(define loop (lambda (n acc) (if (= n 0) acc (loop (- n 1) (+ acc n)))))\n"
    "(loop 20000 0) ; tail calls\n"
    "(define filter (lambda (p l) (if (null l) () (if (p (car l)) (cons (car l) (filter p (cdr l))) (filter p (cdr l))))))\n"
    "(define primes (lambda (l) (if (null l) () (cons (car l) (primes (filter (lambda (x) (if (= 0 (mod x (car l))) () t)) (cdr l)))))))\n"
    "(primes (range 2 60))\n"
    "(define safe (lambda (q d l) (if (null l) t (if (= (car l) q) () (if (= (car l) (+ q d)) () (if (= (car l) (- q d)) () (safe q (+ d 1) (cdr l))))))))\n"
    "(define place (lambda (n row q board) (if (= row 0) 1 (if (= q 0) 0 (+ (if (safe q 1 board) (place n (- row 1) n (cons q board)) 0) (place n row (- q 1) board))))))\n"
    "(let ((n 6) (m (+ n 1))) (list (place n n n ()) (place m m m ()))) ; queens\n"
    "(undefined 1)  (mod 1 0)  (1 2)  (list 1 2";

int main(void) {
    setup();
    in = program;
    for (skip(); *in; skip()) {
        print(eval(read_value(), nil));
        putchar('\n');
    }
    return errors;
}
