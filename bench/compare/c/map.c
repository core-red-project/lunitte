#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
/* The size comes from the command line, so it cannot be computed at compile time. */
static uint64_t size(int argc, char **argv, uint64_t d) { return argc > 1 ? strtoull(argv[1], 0, 10) : d; }
/* C has no map in its library: a small open-addressing table. */
#define SLOTS (1 << 19)
static uint64_t keys[SLOTS], values[SLOTS];
static size_t slot(uint64_t k) { size_t i = (k * 0x9E3779B97F4A7C15ull) >> 45; while (keys[i] && keys[i] != k + 1) i = (i + 1) % SLOTS; return i; }
int main(int c, char **v) {
    uint64_t n = size(c, v, 200000), a = 0;
    for (uint64_t i = 0; i < n; i++) { size_t s = slot(i); keys[s] = i + 1; values[s] = i; }
    for (uint64_t i = 0; i < n; i++) a += values[slot(i)];
    printf("%llu\n", (unsigned long long)a);
}
