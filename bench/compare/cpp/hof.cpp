#include <vector>
#include <cstdio>
#include <cstdint>
#include <cstdlib>
static uint64_t size(int argc, char **argv, uint64_t d) { return argc > 1 ? std::strtoull(argv[1], nullptr, 10) : d; }
int main(int c, char **v) {
    uint64_t n = size(c, v, 1000000), sum = 0;
    std::vector<uint64_t> xs, ys, zs;
    for (uint64_t i = 0; i < n; i++) xs.push_back(i);
    for (auto x : xs) ys.push_back(x * 2);
    for (auto y : ys) if (y % 3 == 0) zs.push_back(y);
    for (auto z : zs) sum += z;
    std::printf("%llu\n", (unsigned long long)sum);
}
