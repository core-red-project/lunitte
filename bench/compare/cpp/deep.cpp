#include <cstdio>
#include <cstdint>
#include <cstdlib>
static uint64_t size(int argc, char **argv, uint64_t d) { return argc > 1 ? std::strtoull(argv[1], nullptr, 10) : d; }
static uint64_t s(uint64_t n) { return n == 0 ? 0 : n + s(n - 1); }
int main(int c, char **v) { std::printf("%llu\n", (unsigned long long)s(size(c, v, 200000))); }
