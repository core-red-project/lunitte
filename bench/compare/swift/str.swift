// The size comes from the command line, so it cannot be computed at compile time.
func size(_ d: Int) -> Int { CommandLine.arguments.count > 1 ? Int(CommandLine.arguments[1]) ?? d : d }
func run(_ n: Int) -> Int { var s = ""; for _ in 0..<n { s.append("x") }; return s.utf8.count }
print(run(size(100_000)))
