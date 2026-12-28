#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
/* The size comes from the command line, so it cannot be computed at compile time. */
static uint64_t size(int argc, char **argv, uint64_t d) { return argc > 1 ? strtoull(argv[1], 0, 10) : d; }
static uint64_t s(uint64_t n) { return n == 0 ? 0 : n + s(n - 1); }
int main(int c, char **v) { printf("%llu\n", (unsigned long long)s(size(c, v, 200000))); }
