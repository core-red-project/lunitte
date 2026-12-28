#include <stdio.h>
#include <stdint.h>
int main(int c, char **v) {
    static unsigned char chunk[65536];
    FILE *f = c > 1 ? fopen(v[1], "rb") : 0;
    if (!f) return 1;
    uint64_t sum = 0; size_t n;
    while ((n = fread(chunk, 1, sizeof chunk, f)) > 0) for (size_t i = 0; i < n; i++) sum += chunk[i];
    fclose(f);
    printf("%llu\n", (unsigned long long)sum);
}
