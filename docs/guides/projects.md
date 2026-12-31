# Projects and Dependencies

`Cosmos.toml` marks the root of a project. An empty one is enough.

**Experimental:** the manifest and dependencies may change in any release, as
Cosmos becomes a tool of its own ([API stability](../reference/api-stability.md)).

```toml
[project]
name = "audio"            # defaults to the folder's name
entry = "src/main.lun"    # defaults to main.lun

[dependencies]
shapes = { path = "../shapes" }
riff = { git = "https://example.com/riff.git", tag = "v1" }   # or rev, or branch
```

| Command | Effect |
|---|---|
| `lunitte run .` | Runs the entry; any folder with a manifest can be given |
| `lunitte fetch` | Downloads missing dependencies and pins them in `Cosmos.lock` |
| `lunitte update` | Moves them to their newest commit |

* Commit `Cosmos.lock`.
* Only `fetch` and `update` use the network. Git runs without hooks or submodules.
* Packages are kept in `LUNITTE_HOME` (default `~/.lunitte`).
* `use riff::Chunk;` reads from the dependency named `riff`.

The rules are in the [specification](../language/specification/README.md) §6.1.
