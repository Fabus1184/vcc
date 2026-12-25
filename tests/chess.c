/* Counts chess positions (perft) with a complete move generator. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

enum { EMPTY, PAWN, KNIGHT, BISHOP, ROOK, QUEEN, KING };
enum { WK = 1, WQ = 2, BK = 4, BQ = 8 };

/* 10x12 board with a border of OFF squares. Black pieces are negative. */
#define OFF 99
#define SQUARE(file, rank) (21 + (file) + 10 * (rank))

struct position {
    signed char board[120];
    int side; /* 1 or -1 */
    int castling, passant;
    int king[2];
};

struct move { unsigned char from, to, promote; };

static const int knight_steps[] = { -21, -19, -12, -8, 8, 12, 19, 21 };
static const int king_steps[] = { -11, -10, -9, -1, 1, 9, 10, 11 };

static int king_index(int side) { return side > 0 ? 0 : 1; }

static int attacked(const struct position *p, int sq, int by) {
    if (p->board[sq - 9 * by] == PAWN * by || p->board[sq - 11 * by] == PAWN * by)
        return 1;
    for (int i = 0; i < 8; i++) {
        if (p->board[sq + knight_steps[i]] == KNIGHT * by)
            return 1;
        int step = king_steps[i], to = sq + step;
        if (p->board[to] == KING * by)
            return 1;
        int straight = abs(step) == 1 || abs(step) == 10;
        while (p->board[to] == EMPTY)
            to += step;
        int piece = p->board[to] == OFF ? EMPTY : p->board[to] * by;
        if (piece == QUEEN || piece == (straight ? ROOK : BISHOP))
            return 1;
    }
    return 0;
}

static struct move *add(struct move *m, int from, int to, int promote) {
    m->from = from;
    m->to = to;
    m->promote = promote;
    return m + 1;
}

static struct move *add_pawn(struct move *m, int from, int to) {
    int rank = (to - 21) / 10;
    if (rank != 0 && rank != 7)
        return add(m, from, to, EMPTY);
    for (int piece = KNIGHT; piece <= QUEEN; piece++)
        m = add(m, from, to, piece);
    return m;
}

static struct move *pawn_moves(const struct position *p, int from, struct move *m) {
    int up = 10 * p->side, rank = (from - 21) / 10;
    if (p->board[from + up] == EMPTY) {
        m = add_pawn(m, from, from + up);
        if (rank == (p->side > 0 ? 1 : 6) && p->board[from + 2 * up] == EMPTY)
            m = add(m, from, from + 2 * up, EMPTY);
    }
    for (int side = -1; side <= 1; side += 2) {
        int to = from + up + side, target = p->board[to];
        if ((target != OFF && target * p->side < 0) || (to == p->passant && to))
            m = add_pawn(m, from, to);
    }
    return m;
}

static struct move *piece_moves(const struct position *p, int from, struct move *m) {
    int piece = abs(p->board[from]);
    const int *steps = piece == KNIGHT ? knight_steps : king_steps;
    for (int i = 0; i < 8; i++) {
        int step = steps[i], straight = abs(step) == 1 || abs(step) == 10;
        if ((piece == BISHOP && straight) || (piece == ROOK && !straight))
            continue;
        for (int to = from + step; p->board[to] != OFF; to += step) {
            int target = p->board[to] * p->side;
            if (target > 0)
                break;
            m = add(m, from, to, EMPTY);
            if (target < 0 || piece == KNIGHT || piece == KING)
                break;
        }
    }
    return m;
}

static struct move *castling_moves(const struct position *p, struct move *m) {
    int white = p->side > 0, home = SQUARE(4, white ? 0 : 7);
    const signed char *b = p->board + home;
    if (attacked(p, home, -p->side))
        return m;
    if (p->castling & (white ? WK : BK) && !b[1] && !b[2] && !attacked(p, home + 1, -p->side))
        m = add(m, home, home + 2, EMPTY);
    if (p->castling & (white ? WQ : BQ) && !b[-1] && !b[-2] && !b[-3] && !attacked(p, home - 1, -p->side))
        m = add(m, home, home - 2, EMPTY);
    return m;
}

static int generate(const struct position *p, struct move *list) {
    struct move *m = list;
    for (int rank = 0; rank < 8; rank++)
        for (int file = 0; file < 8; file++) {
            int sq = SQUARE(file, rank), piece = p->board[sq] * p->side;
            if (piece == PAWN)
                m = pawn_moves(p, sq, m);
            else if (piece > PAWN)
                m = piece_moves(p, sq, m);
        }
    return castling_moves(p, m) - list;
}

static int rights_lost(int sq) {
    switch (sq) {
    case SQUARE(0, 0): return WQ;
    case SQUARE(4, 0): return WK | WQ;
    case SQUARE(7, 0): return WK;
    case SQUARE(0, 7): return BQ;
    case SQUARE(4, 7): return BK | BQ;
    case SQUARE(7, 7): return BK;
    }
    return 0;
}

/* Returns whether the move was legal. */
static int play(struct position *p, struct move m) {
    int side = p->side, piece = p->board[m.from] * side;
    p->board[m.to] = m.promote ? m.promote * side : p->board[m.from];
    p->board[m.from] = EMPTY;
    if (piece == PAWN && m.to == p->passant)
        p->board[m.to - 10 * side] = EMPTY;
    p->passant = piece == PAWN && abs(m.to - m.from) == 20 ? (m.from + m.to) / 2 : 0;
    if (piece == KING) {
        p->king[king_index(side)] = m.to;
        if (m.to - m.from == 2) {
            p->board[m.to - 1] = p->board[m.to + 1];
            p->board[m.to + 1] = EMPTY;
        } else if (m.from - m.to == 2) {
            p->board[m.to + 1] = p->board[m.to - 2];
            p->board[m.to - 2] = EMPTY;
        }
    }
    p->castling &= ~(rights_lost(m.from) | rights_lost(m.to));
    p->side = -side;
    return !attacked(p, p->king[king_index(side)], -side);
}

static long perft(const struct position *p, int depth) {
    struct move list[256];
    long nodes = 0;
    if (depth == 0)
        return 1;
    int n = generate(p, list);
    for (int i = 0; i < n; i++) {
        struct position next = *p;
        if (play(&next, list[i]))
            nodes += perft(&next, depth - 1);
    }
    return nodes;
}

static void parse(struct position *p, const char *fen) {
    static const char letters[] = ".pnbrqk";
    memset(p, 0, sizeof *p);
    memset(p->board, OFF, sizeof p->board);
    for (int rank = 0; rank < 8; rank++)
        memset(p->board + SQUARE(0, rank), EMPTY, 8);
    int file = 0, rank = 7;
    for (; *fen != ' '; fen++) {
        if (*fen == '/') {
            file = 0;
            rank--;
        } else if (*fen >= '1' && *fen <= '8') {
            file += *fen - '0';
        } else {
            int white = *fen < 'a', piece = strchr(letters, *fen | 32) - letters;
            if (piece == KING)
                p->king[!white] = SQUARE(file, rank);
            p->board[SQUARE(file++, rank)] = white ? piece : -piece;
        }
    }
    p->side = fen[1] == 'w' ? 1 : -1;
    for (fen += 3; *fen && *fen != ' '; fen++)
        p->castling |= *fen == 'K' ? WK : *fen == 'Q' ? WQ : *fen == 'k' ? BK : *fen == 'q' ? BQ : 0;
}

int main(void) {
    static const struct { const char *name, *fen; int depth; } tests[] = {
        { "start", "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq", 4 },
        { "kiwipete", "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq", 3 },
        { "endgame", "8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 w -", 4 },
        { "promotions", "r3k2r/Pppp1ppp/1b3nbN/nP6/BBP1P3/q4N2/Pp1P2PP/R2Q1RK1 w kq", 3 },
    };
    for (size_t i = 0; i < sizeof tests / sizeof *tests; i++) {
        struct position p;
        parse(&p, tests[i].fen);
        printf("%s:", tests[i].name);
        for (int depth = 1; depth <= tests[i].depth; depth++)
            printf(" %ld", perft(&p, depth));
        putchar('\n');
    }
    return 0;
}
