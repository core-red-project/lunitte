#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
/* The size comes from the command line, so it cannot be computed at compile time. */
static uint64_t size(int argc, char **argv, uint64_t d) { return argc > 1 ? strtoull(argv[1], 0, 10) : d; }
typedef struct Node { struct Node *left, *right; } Node;
static Node *make(uint64_t d) {
    if (!d) return 0;
    Node *n = malloc(sizeof *n); if (!n) abort();
    n->left = make(d - 1); n->right = make(d - 1); return n;
}
static uint64_t count(const Node *t) { return t ? count(t->left) + count(t->right) : 1; }
static void drop(Node *t) { if (t) { drop(t->left); drop(t->right); free(t); } }
int main(int c, char **v) {
    uint64_t d = size(c, v, 15), a = 0;
    for (int i = 0; i < 50; i++) { Node *t = make(d); a += count(t); drop(t); }
    printf("%llu\n", (unsigned long long)a);
}
