#include <unordered_map>
#include <cstdio>
#include <cstdint>
#include <cstdlib>
static uint64_t size(int argc, char **argv, uint64_t d) { return argc > 1 ? std::strtoull(argv[1], nullptr, 10) : d; }
int main(int c, char **v) {
    uint64_t n = size(c, v, 200000), a = 0;
    std::unordered_map<uint64_t, uint64_t> m;
    for (uint64_t i = 0; i < n; i++) m[i] = i;
    for (uint64_t i = 0; i < n; i++) a += m[i];
    std::printf("%llu\n", (unsigned long long)a);
}
