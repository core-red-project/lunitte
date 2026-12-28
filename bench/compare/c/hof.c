#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
/* The size comes from the command line, so it cannot be computed at compile time. */
static uint64_t size(int argc, char **argv, uint64_t d) { return argc > 1 ? strtoull(argv[1], 0, 10) : d; }
typedef struct { uint64_t *at; size_t len, cap; } List;
static void push(List *l, uint64_t x) {
    if (l->len == l->cap) { l->cap = l->cap ? l->cap * 2 : 8; l->at = realloc(l->at, l->cap * 8); if (!l->at) abort(); }
    l->at[l->len++] = x;
}
int main(int c, char **v) {
    uint64_t n = size(c, v, 1000000), sum = 0;
    List xs = {0}, ys = {0}, zs = {0};
    for (uint64_t i = 0; i < n; i++) push(&xs, i);
    for (size_t i = 0; i < xs.len; i++) push(&ys, xs.at[i] * 2);
    for (size_t i = 0; i < ys.len; i++) if (ys.at[i] % 3 == 0) push(&zs, ys.at[i]);
    for (size_t i = 0; i < zs.len; i++) sum += zs.at[i];
    printf("%llu\n", (unsigned long long)sum);
}
