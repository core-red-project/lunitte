#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
/* The size comes from the command line, so it cannot be computed at compile time. */
static uint64_t size(int argc, char **argv, uint64_t d) { return argc > 1 ? strtoull(argv[1], 0, 10) : d; }
static uint64_t fib(uint64_t n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); }
int main(int c, char **v) { printf("%llu\n", (unsigned long long)fib(size(c, v, 30))); }
