#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
/* The size comes from the command line, so it cannot be computed at compile time. */
static uint64_t size(int argc, char **argv, uint64_t d) { return argc > 1 ? strtoull(argv[1], 0, 10) : d; }
int main(int c, char **v) { uint64_t n = size(c, v, 10000000), a = 0; for (uint64_t i = 0; i != n; i++) a += i % 7; printf("%llu\n", (unsigned long long)a); }
