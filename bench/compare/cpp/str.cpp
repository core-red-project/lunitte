#include <string>
#include <cstdio>
#include <cstdint>
#include <cstdlib>
static uint64_t size(int argc, char **argv, uint64_t d) { return argc > 1 ? std::strtoull(argv[1], nullptr, 10) : d; }
int main(int c, char **v) {
    uint64_t n = size(c, v, 100000); std::string s;
    for (uint64_t i = 0; i < n; i++) s += 'x';
    std::printf("%zu\n", s.size());
}
