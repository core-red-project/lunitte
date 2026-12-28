// The size comes from the command line, so it cannot be computed at compile time.
func size(_ d: Int) -> Int { CommandLine.arguments.count > 1 ? Int(CommandLine.arguments[1]) ?? d : d }
func run(_ n: Int) -> Int {
    var xs: [Int] = [], ys: [Int] = [], zs: [Int] = [], sum = 0
    for i in 0..<n { xs.append(i) }
    for x in xs { ys.append(x * 2) }
    for y in ys where y % 3 == 0 { zs.append(y) }
    for z in zs { sum += z }
    return sum
}
print(run(size(1_000_000)))
