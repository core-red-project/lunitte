#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
/* The size comes from the command line, so it cannot be computed at compile time. */
static uint64_t size(int argc, char **argv, uint64_t d) { return argc > 1 ? strtoull(argv[1], 0, 10) : d; }
int main(int c, char **v) {
    uint64_t n = size(c, v, 100000); char *s = 0; size_t len = 0, cap = 0;
    for (uint64_t i = 0; i < n; i++) {
        if (len == cap) { cap = cap ? cap * 2 : 8; s = realloc(s, cap); if (!s) abort(); }
        s[len++] = 'x';
    }
    printf("%zu\n", len);
}
