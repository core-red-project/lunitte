def main():
    b = bytearray()
    for i in range(3000000):
        b.append(i % 251)
    for i in range(3000000):
        b[i] = b[i] // 2
    s = 0
    for x in b:
        s += x
    print(f"({len(b)}, {s})")


main()
