// The size comes from the command line, so it cannot be computed at compile time.
func size(_ d: Int) -> Int { CommandLine.arguments.count > 1 ? Int(CommandLine.arguments[1]) ?? d : d }
func fib(_ n: Int) -> Int { n < 2 ? n : fib(n - 1) + fib(n - 2) }
print(fib(size(30)))
