#include <vector>
#include <cstdio>
#include <cstdint>
#include <cstdlib>
static uint64_t size(int argc, char **argv, uint64_t d) { return argc > 1 ? std::strtoull(argv[1], nullptr, 10) : d; }
int main(int c, char **v) {
    uint64_t n = size(c, v, 1000000);
    std::vector<uint64_t> a(1000, 0);
    for (uint64_t i = 0; i < n; i++) a[i % 1000] += 1;
    std::printf("%llu\n", (unsigned long long)a[7]);
}
