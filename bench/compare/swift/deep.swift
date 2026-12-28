// The size comes from the command line, so it cannot be computed at compile time.
func size(_ d: Int) -> Int { CommandLine.arguments.count > 1 ? Int(CommandLine.arguments[1]) ?? d : d }
func s(_ n: Int) -> Int { n == 0 ? 0 : n + s(n - 1) }
print(s(size(200_000)))
