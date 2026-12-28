#include <memory>
#include <cstdio>
#include <cstdint>
#include <cstdlib>
static uint64_t size(int argc, char **argv, uint64_t d) { return argc > 1 ? std::strtoull(argv[1], nullptr, 10) : d; }
struct Node { std::unique_ptr<Node> left, right; };
static std::unique_ptr<Node> make(uint64_t d) {
    if (!d) return nullptr;
    return std::unique_ptr<Node>(new Node{make(d - 1), make(d - 1)});
}
static uint64_t count(const Node *t) { return t ? count(t->left.get()) + count(t->right.get()) : 1; }
int main(int c, char **v) {
    uint64_t d = size(c, v, 15), a = 0;
    for (int i = 0; i < 50; i++) a += count(make(d).get());
    std::printf("%llu\n", (unsigned long long)a);
}
