// The size comes from the command line, so it cannot be computed at compile time.
func size(_ d: Int) -> Int { CommandLine.arguments.count > 1 ? Int(CommandLine.arguments[1]) ?? d : d }
func run(_ n: Int) -> Int {
    var m: [Int: Int] = [:]
    for i in 0..<n { m[i] = i }
    var a = 0
    for i in 0..<n { a += m[i] ?? 0 }
    return a
}
print(run(size(200_000)))
