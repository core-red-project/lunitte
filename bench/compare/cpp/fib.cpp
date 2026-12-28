#include <cstdio>
#include <cstdint>
#include <cstdlib>
static uint64_t size(int argc, char **argv, uint64_t d) { return argc > 1 ? std::strtoull(argv[1], nullptr, 10) : d; }
static uint64_t fib(uint64_t n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); }
int main(int c, char **v) { std::printf("%llu\n", (unsigned long long)fib(size(c, v, 30))); }
