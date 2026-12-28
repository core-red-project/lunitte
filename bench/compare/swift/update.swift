// The size comes from the command line, so it cannot be computed at compile time.
func size(_ d: Int) -> Int { CommandLine.arguments.count > 1 ? Int(CommandLine.arguments[1]) ?? d : d }
func run(_ n: Int) -> Int { var a = [Int](repeating: 0, count: 1000); for i in 0..<n { a[i % 1000] += 1 }; return a[7] }
print(run(size(1_000_000)))
