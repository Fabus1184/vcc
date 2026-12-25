#include <stdio.h>

static unsigned char tape[30000];

static void run(const char *p) {
    unsigned char *cell = tape;
    for (; *p; p++) {
        int depth;
        switch (*p) {
        case '>': cell++; break;
        case '<': cell--; break;
        case '+': ++*cell; break;
        case '-': --*cell; break;
        case '.': putchar(*cell); break;
        case '[':
            if (*cell) break;
            for (depth = 1; depth; ) {
                p++;
                depth += (*p == '[') - (*p == ']');
            }
            break;
        case ']':
            if (!*cell) break;
            for (depth = 1; depth; ) {
                p--;
                depth += (*p == ']') - (*p == '[');
            }
            break;
        }
    }
}

int main(void) {
    run("++++++++[>++++[>++>+++>+++>+<<<<-]>+>+>->>+[<]<-]"
        ">>.>---.+++++++..+++.>>.<-.<.+++.------.--------.>>+.>++.");
    return 0;
}
