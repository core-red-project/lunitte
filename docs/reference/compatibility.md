# Compatibility Policy

## One version

The compiler, the runtime library, the standard library and the specification
share one version number, `MAJOR.MINOR.PATCH`
([Semantic Versioning](https://semver.org/spec/v2.0.0.html)). Use `lunitte` with
the `liblunitte_rt.a` of its own release: mixing versions is not supported.

## What a new version may change

| Release | A program that was valid | Behaviour of a valid program |
|---|---|---|
| Patch | stays valid | unchanged, except to fix a fault against the specification |
| Minor, before 1.0 | may stop being valid | may change |
| Minor, from 1.0 | stays valid | unchanged |
| Major | may stop being valid | may change |

**Before 1.0.0** the language is still moving. Every change that breaks a program
or a script is listed in the [changelog](../../CHANGELOG.md) under
**Breaking**, with what to write instead.

**From 1.0.0** something is removed only in a major version, after at least one
minor version in which using it gives a deprecation warning.

A fix for a security fault may break a program in any release. The changelog says
so.

## Covered

Everything [API stability](api-stability.md) calls public and stable, and also:

* A diagnostic code keeps its meaning and is never given to another one.
* Exit codes keep their meaning.
* `--json` output may gain fields; it does not lose or rename them in a patch.
* An executable that was built keeps working: it needs no `lunitte` to run.

## Not covered

What is experimental, Cosmos included (`Cosmos.toml`, `Cosmos.lock`,
dependencies), the wording of messages, the output of `lex` and `parse`, speed, memory use below
the limits, the intermediate representation, the symbols of the runtime library,
and every Rust API of the crates.

## Platforms

Releases are made for Linux x86-64, Linux arm64 (glibc 2.39 or later) and macOS
on Apple silicon. Dropping one is a breaking change. The Rust version needed to
build from source (now 1.93) may rise in a minor release.
