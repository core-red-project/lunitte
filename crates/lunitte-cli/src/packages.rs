//! `lunitte.toml`, its dependencies and `lunitte.lock`.
//!
//! A dependency is a directory or a git repository with its own manifest. Its
//! name is the first segment of its modules, one for the whole program. Only
//! `fetch` and `update` reach the network; `lunitte.lock` keeps the commits.

use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

pub const MANIFEST: &str = "lunitte.toml";
const LOCK: &str = "lunitte.lock";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Path(String),
    /// A repository, and the `rev`, `tag` or `branch` wanted, if any.
    Git(String, Option<(&'static str, String)>),
}

#[derive(Default)]
pub struct Manifest {
    pub name: Option<String>,
    pub entry: Option<String>,
    pub dependencies: BTreeMap<String, Source>,
}

pub fn manifest(dir: &Path) -> Result<Manifest, String> {
    let file = dir.join(MANIFEST);
    let shown = file.display();
    let text = fs::read_to_string(&file).map_err(|e| format!("{shown}: {e}"))?;
    let table: toml::Table = text.parse().map_err(|e| format!("{shown}: {e}"))?;
    let mut out = Manifest::default();
    for (section, value) in &table {
        match (section.as_str(), value.as_table()) {
            ("project", Some(project)) => {
                for (key, value) in project {
                    let slot = match key.as_str() {
                        "name" => &mut out.name,
                        "entry" => &mut out.entry,
                        _ => return Err(format!("{shown}: unknown key `project.{key}`")),
                    };
                    let text = value.as_str().filter(|s| !s.is_empty());
                    let text =
                        text.ok_or_else(|| format!("{shown}: `project.{key}` must be text"))?;
                    *slot = Some(text.to_owned());
                }
            }
            ("dependencies", Some(dependencies)) => {
                for (name, value) in dependencies {
                    let source = dependency(name, value).map_err(|e| format!("{shown}: {e}"))?;
                    out.dependencies.insert(name.clone(), source);
                }
            }
            _ => return Err(format!("{shown}: unknown entry `{section}`")),
        }
    }
    Ok(out)
}

fn dependency(name: &str, value: &toml::Value) -> Result<Source, String> {
    let word = name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_');
    if !word || name == "std" {
        return Err(format!("`{name}` cannot name a dependency"));
    }
    let shape =
        || format!("`{name}` needs `path`, or `git` with at most one of `rev`, `tag` and `branch`");
    let mut keys = BTreeMap::new();
    for (key, value) in value.as_table().ok_or_else(shape)? {
        let text = value.as_str().filter(|s| !s.is_empty()).ok_or_else(shape)?;
        keys.insert(key.as_str(), text.to_owned());
    }
    let (path, git) = (keys.remove("path"), keys.remove("git"));
    let mut wanted = None;
    for kind in ["rev", "tag", "branch"] {
        if let Some(value) = keys.remove(kind) {
            // Nothing that git would read as an option.
            if wanted.is_some() || value.starts_with('-') {
                return Err(shape());
            }
            wanted = Some((kind, value));
        }
    }
    match (path, git) {
        (Some(path), None) if wanted.is_none() && keys.is_empty() => Ok(Source::Path(path)),
        (None, Some(url)) if keys.is_empty() => Ok(Source::Git(url, wanted)),
        _ => Err(shape()),
    }
}

/// What may be done to get a dependency that is not at hand.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Offline,
    /// Download what is missing, at the locked commit when there is one.
    Fetch,
    /// Forget the locked commits.
    Update,
}

struct Package {
    dir: PathBuf,
    entry: PathBuf,
    dependencies: BTreeSet<String>,
}

/// A program's root and every package it depends on.
pub struct Project {
    root: PathBuf,
    dependencies: BTreeSet<String>,
    packages: BTreeMap<String, Package>,
}

/// Where downloads are kept: `LUNITTE_HOME`, or `.lunitte` in the home directory.
fn cache() -> Result<PathBuf, String> {
    env::var_os("LUNITTE_HOME")
        .map(PathBuf::from)
        .or_else(|| env::home_dir().map(|home| home.join(".lunitte")))
        .ok_or_else(|| "there is no home directory: set LUNITTE_HOME".to_owned())
}

impl Project {
    /// The project whose root is `root`, which need not have a manifest.
    pub fn open(root: &Path, mode: Mode) -> Result<Self, String> {
        if !root.join(MANIFEST).is_file() {
            return Ok(Self {
                root: root.to_path_buf(),
                dependencies: BTreeSet::new(),
                packages: BTreeMap::new(),
            });
        }
        let top = manifest(root)?;
        // A project without dependencies needs no home directory.
        let cache = if top.dependencies.is_empty() {
            PathBuf::new()
        } else {
            cache()?
        };
        Self::resolve(root, &top, mode, &cache)
    }

    fn resolve(root: &Path, top: &Manifest, mode: Mode, cache: &Path) -> Result<Self, String> {
        let locked = if mode == Mode::Update {
            Vec::new()
        } else {
            read_lock(root)?
        };
        let mut lock = Vec::new();
        let mut packages: BTreeMap<String, Package> = BTreeMap::new();
        let mut sources: BTreeMap<String, (Source, PathBuf)> = BTreeMap::new();
        // Each dependency, with the directory that asks for it and, when that is
        // inside a download, the download it must not leave.
        let mut pending: VecDeque<(String, Source, PathBuf, Option<PathBuf>)> = top
            .dependencies
            .iter()
            .map(|(n, s)| (n.clone(), s.clone(), root.to_path_buf(), None))
            .collect();
        while let Some((name, source, from, inside)) = pending.pop_front() {
            let (dir, inside) = match &source {
                Source::Path(path) => {
                    let dir = from.join(path);
                    let dir = dir
                        .canonicalize()
                        .map_err(|e| format!("dependency `{name}`: {}: {e}", dir.display()))?;
                    if inside.as_ref().is_some_and(|i| !dir.starts_with(i)) {
                        return Err(format!(
                            "dependency `{name}`: a downloaded package cannot reach outside itself"
                        ));
                    }
                    (dir, inside)
                }
                Source::Git(url, wanted) => {
                    // Otherwise a download could compile in any repository on
                    // this machine.
                    if inside.is_some() && !remote(url) {
                        return Err(format!(
                            "dependency `{name}`: a downloaded package cannot reach outside itself"
                        ));
                    }
                    let found = locked.iter().find(|l| {
                        l.name == name && l.url == *url && l.wanted == wanted_text(wanted.as_ref())
                    });
                    let commit = found.map(|l| l.commit.as_str());
                    let (dir, commit) = download(cache, &from, url, wanted.as_ref(), commit, mode)
                        .map_err(|e| format!("dependency `{name}`: {e}"))?;
                    lock.push(Locked {
                        name: name.clone(),
                        url: url.clone(),
                        wanted: wanted_text(wanted.as_ref()),
                        commit,
                    });
                    let dir = dir
                        .canonicalize()
                        .map_err(|e| format!("{}: {e}", dir.display()))?;
                    (dir.clone(), Some(dir))
                }
            };
            if let Some((other, at)) = sources.get(&name) {
                let same = *at == dir || matches!(source, Source::Git(..)) && *other == source;
                if !same {
                    return Err(format!("two different dependencies are named `{name}`"));
                }
                continue;
            }
            let manifest = manifest(&dir).map_err(|e| format!("dependency `{name}`: {e}"))?;
            let entry = PathBuf::from(manifest.entry.as_deref().unwrap_or("main.lun"));
            if !entry
                .components()
                .all(|c| matches!(c, Component::Normal(_)))
            {
                return Err(format!("dependency `{name}`: `entry` must stay inside it"));
            }
            for (other, source) in &manifest.dependencies {
                pending.push_back((other.clone(), source.clone(), dir.clone(), inside.clone()));
            }
            sources.insert(name.clone(), (source, dir.clone()));
            packages.insert(
                name,
                Package {
                    dependencies: manifest.dependencies.into_keys().collect(),
                    dir,
                    entry,
                },
            );
        }
        if mode != Mode::Offline {
            write_lock(root, lock)?;
        }
        let project = Self {
            root: root.to_path_buf(),
            dependencies: top.dependencies.keys().cloned().collect(),
            packages,
        };
        project.no_shadows()?;
        Ok(project)
    }

    /// A module and a dependency of the same name would be told apart by neither.
    fn no_shadows(&self) -> Result<(), String> {
        let own = std::iter::once((&self.root, &self.dependencies));
        let others = self.packages.values().map(|p| (&p.dir, &p.dependencies));
        for (dir, dependencies) in own.chain(others) {
            for name in dependencies {
                let module = dir.join(name);
                if module.with_extension("lun").is_file() {
                    return Err(format!(
                        "`{name}` is both a dependency and a module of {}",
                        dir.display()
                    ));
                }
            }
        }
        Ok(())
    }

    /// The file of a module, named by its segments.
    pub fn file(&self, module: &[String]) -> PathBuf {
        let package = module.first().and_then(|n| self.packages.get(n));
        let (dir, rest) = match package {
            Some(package) if module.len() == 1 => return package.dir.join(&package.entry),
            Some(package) => (&package.dir, &module[1..]),
            None => (&self.root, module),
        };
        let mut file = dir.clone();
        file.extend(rest);
        file.set_extension("lun");
        file
    }

    /// The program-wide path of `use path`, written in the module `from`.
    pub fn qualify(&self, from: &[String], path: &[String]) -> Result<Vec<String>, String> {
        let package = from.first().and_then(|n| self.packages.get_key_value(n));
        let dependencies = package.map_or(&self.dependencies, |(_, p)| &p.dependencies);
        let Some(first) = path.first() else {
            return Ok(path.to_vec());
        };
        if dependencies.contains(first) {
            return Ok(path.to_vec());
        }
        if let Some((name, _)) = package {
            return Ok(std::iter::once(name).chain(path).cloned().collect());
        }
        if self.packages.contains_key(first) {
            return Err(format!("`{first}` is not a dependency of this project"));
        }
        Ok(path.to_vec())
    }
}

struct Locked {
    name: String,
    url: String,
    wanted: String,
    commit: String,
}

fn wanted_text(wanted: Option<&(&str, String)>) -> String {
    wanted.map_or_else(String::new, |(kind, value)| format!("{kind}={value}"))
}

fn read_lock(root: &Path) -> Result<Vec<Locked>, String> {
    let file = root.join(LOCK);
    let text = match fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", file.display())),
    };
    let wrong = || format!("{}: not a lock file; run `lunitte update`", file.display());
    let table: toml::Table = text.parse().map_err(|_| wrong())?;
    let packages = table.get("package").and_then(toml::Value::as_array);
    packages
        .into_iter()
        .flatten()
        .map(|p| {
            let get = |key: &str| p.get(key).and_then(toml::Value::as_str).map(str::to_owned);
            let commit = get("commit").filter(|c| c.bytes().all(|b| b.is_ascii_hexdigit()));
            Ok(Locked {
                name: get("name").ok_or_else(wrong)?,
                url: get("git").ok_or_else(wrong)?,
                wanted: get("wanted").unwrap_or_default(),
                commit: commit.filter(|c| !c.is_empty()).ok_or_else(wrong)?,
            })
        })
        .collect()
}

fn write_lock(root: &Path, mut lock: Vec<Locked>) -> Result<(), String> {
    let file = root.join(LOCK);
    if lock.is_empty() && !file.exists() {
        return Ok(());
    }
    lock.sort_by(|a, b| a.name.cmp(&b.name));
    lock.dedup_by(|a, b| a.name == b.name);
    let packages = lock.into_iter().map(|l| {
        let mut table = toml::Table::new();
        table.insert("name".to_owned(), l.name.into());
        table.insert("git".to_owned(), l.url.into());
        if !l.wanted.is_empty() {
            table.insert("wanted".to_owned(), l.wanted.into());
        }
        table.insert("commit".to_owned(), l.commit.into());
        toml::Value::Table(table)
    });
    let mut table = toml::Table::new();
    table.insert("package".to_owned(), toml::Value::Array(packages.collect()));
    let text = format!("# Written by `lunitte fetch`. Keep it with the project.\n{table}");
    fs::write(&file, text).map_err(|e| format!("{}: {e}", file.display()))
}

/// Whether git would fetch `url` over the network: `https`, `ssh` or the
/// `user@host:path` form of `ssh`.
fn remote(url: &str) -> bool {
    if url.contains("://") {
        return url.starts_with("https://") || url.starts_with("ssh://");
    }
    url.split_once(':')
        .is_some_and(|(host, _)| host.contains('@') && !host.contains(['/', '\\']))
}

/// Runs git with no prompts, no hooks, no links and no transport that runs a
/// command.
fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "https:ssh:file")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.symlinks=false",
        ])
        .args(args)
        .output()
        .map_err(|e| format!("cannot run `git`: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

/// The checkout of a repository at the locked or wanted commit, and that commit.
fn download(
    cache: &Path,
    from: &Path,
    url: &str,
    wanted: Option<&(&str, String)>,
    locked: Option<&str>,
    mode: Mode,
) -> Result<(PathBuf, String), String> {
    let digest = Sha256::digest(url.as_bytes());
    let mut start = [0; 8];
    start.copy_from_slice(&digest[..8]);
    let key = format!("{:016x}", u64::from_be_bytes(start));
    let repository = cache.join("git").join(key);
    if let Some(commit) = locked {
        let dir = repository.join(commit);
        if dir.is_dir() {
            return Ok((dir, commit.to_owned()));
        }
    }
    if mode == Mode::Offline {
        return Err("it has not been downloaded: run `lunitte fetch`".to_owned());
    }
    fs::create_dir_all(&repository).map_err(|e| format!("{}: {e}", repository.display()))?;
    let clone = repository.join(format!("clone-{}", std::process::id()));
    let _ = fs::remove_dir_all(&clone);
    let target = clone.to_string_lossy().into_owned();
    let result = git(
        from,
        &["clone", "--quiet", "--no-checkout", "--", url, &target],
    )
    .and_then(|_| {
        let name = match (locked, wanted) {
            (Some(commit), _) => commit.to_owned(),
            (None, Some(("branch", branch))) => format!("refs/remotes/origin/{branch}"),
            (None, Some(("tag", tag))) => format!("refs/tags/{tag}"),
            (None, Some((_, rev))) => rev.clone(),
            (None, None) => "HEAD".to_owned(),
        };
        let commit = git(
            &clone,
            &["rev-parse", "--verify", &format!("{name}^{{commit}}")],
        )
        .map_err(|_| format!("`{url}` has no `{name}`"))?;
        git(&clone, &["checkout", "--quiet", "--detach", &commit])?;
        Ok(commit)
    });
    let commit = match result {
        Ok(commit) => commit,
        Err(e) => {
            let _ = fs::remove_dir_all(&clone);
            return Err(e);
        }
    };
    let dir = repository.join(&commit);
    if dir.is_dir() {
        let _ = fs::remove_dir_all(&clone);
    } else {
        fs::rename(&clone, &dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    Ok((dir, commit))
}

#[cfg(test)]
mod tests {
    use super::{LOCK, Mode, Project, git, manifest, remote};
    use std::fs;
    use std::path::{Path, PathBuf};

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lunitte-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
        dir
    }

    fn write(file: &Path, text: &str) {
        let parent = file.parent().unwrap_or(file);
        fs::create_dir_all(parent).unwrap_or_else(|e| panic!("{e}"));
        fs::write(file, text).unwrap_or_else(|e| panic!("{e}"));
    }

    fn resolve(dir: &Path, mode: Mode) -> Result<Project, String> {
        let top = manifest(&dir.join("app"))?;
        Project::resolve(&dir.join("app"), &top, mode, &dir.join("cache"))
    }

    fn said(result: Result<Project, String>) -> String {
        result.err().unwrap_or_default()
    }

    fn path(segments: &[&str]) -> Vec<String> {
        segments.iter().map(|&s| s.to_owned()).collect()
    }

    #[test]
    fn packages_see_only_what_they_declare() {
        let dir = scratch("paths");
        write(
            &dir.join("app/lunitte.toml"),
            "[dependencies]\na = { path = \"../a\" }\n",
        );
        write(
            &dir.join("a/lunitte.toml"),
            "[dependencies]\nb = { path = \"../b\" }\n",
        );
        write(
            &dir.join("b/lunitte.toml"),
            "[project]\nentry = \"src/lib.lun\"\n",
        );
        let project = resolve(&dir, Mode::Offline).unwrap_or_else(|e| panic!("{e}"));
        let in_a = path(&["a", "wav"]);
        assert_eq!(
            project.qualify(&in_a, &path(&["riff"])),
            Ok(path(&["a", "riff"]))
        );
        assert_eq!(
            project.qualify(&in_a, &path(&["b", "x"])),
            Ok(path(&["b", "x"]))
        );
        assert!(project.qualify(&[], &path(&["b", "x"])).is_err());
        assert!(project.file(&path(&["b"])).ends_with("b/src/lib.lun"));
        assert!(project.file(&in_a).ends_with("a/wav.lun"));
        write(&dir.join("app/a.lun"), "");
        assert!(said(resolve(&dir, Mode::Offline)).contains("both a dependency and a module"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_repository_stays_at_its_commit_until_update() {
        let dir = scratch("git");
        let remote = dir.join("remote");
        write(&remote.join("lunitte.toml"), "");
        write(
            &remote.join("main.lun"),
            "pub fn one() -> u8 { return 1; }\n",
        );
        let commit = |message: &str| {
            let done = git(&remote, &["add", "."]).and_then(|_| {
                let who = [
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "commit.gpgsign=false",
                ];
                let mut args = who.to_vec();
                args.extend(["commit", "--quiet", "-m", message]);
                git(&remote, &args)
            });
            done.unwrap_or_else(|e| panic!("{e}"));
        };
        git(&remote, &["init", "--quiet"]).unwrap_or_else(|e| panic!("{e}"));
        commit("one");
        let url = format!("file://{}", remote.display());
        write(
            &dir.join("app/lunitte.toml"),
            &format!("[dependencies]\nr = {{ git = \"{url}\" }}\n"),
        );
        assert!(said(resolve(&dir, Mode::Offline)).contains("lunitte fetch"));
        let first = resolve(&dir, Mode::Fetch).unwrap_or_else(|e| panic!("{e}"));
        let lock = || fs::read_to_string(dir.join("app").join(LOCK)).unwrap_or_default();
        let locked = lock();
        write(
            &remote.join("main.lun"),
            "pub fn one() -> u8 { return 2; }\n",
        );
        commit("two");
        let again = resolve(&dir, Mode::Fetch).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(again.file(&path(&["r"])), first.file(&path(&["r"])));
        assert_eq!(lock(), locked);
        assert!(resolve(&dir, Mode::Offline).is_ok());
        let new = resolve(&dir, Mode::Update).unwrap_or_else(|e| panic!("{e}"));
        assert_ne!(new.file(&path(&["r"])), first.file(&path(&["r"])));
        assert_ne!(lock(), locked);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_download_cannot_depend_on_a_local_repository() {
        for url in ["https://h/r", "ssh://h/r", "git@h:r.git"] {
            assert!(remote(url), "{url}");
        }
        for url in ["file:///r", "/r", "../r", "./a@b:c", "C:\\r", "ext::sh"] {
            assert!(!remote(url), "{url}");
        }
        let dir = scratch("reach");
        let remote = dir.join("remote");
        write(
            &remote.join("lunitte.toml"),
            "[dependencies]\np = { git = \"file:///anywhere\" }\n",
        );
        let who = "-c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -qm a";
        let steps = ["init -q".to_owned(), "add .".to_owned(), who.to_owned()];
        for step in steps {
            let args: Vec<&str> = step.split(' ').collect();
            git(&remote, &args).unwrap_or_else(|e| panic!("{e}"));
        }
        write(
            &dir.join("app/lunitte.toml"),
            &format!(
                "[dependencies]\nr = {{ git = \"file://{}\" }}\n",
                remote.display()
            ),
        );
        assert!(said(resolve(&dir, Mode::Fetch)).contains("outside itself"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_manifest_cannot_pass_options_to_git() {
        let dir = scratch("options");
        for bad in [
            "r = { git = \"x\", rev = \"--upload-pack=touch y\" }",
            "std = { path = \".\" }",
            "r = { path = \".\", git = \"x\" }",
        ] {
            write(
                &dir.join("lunitte.toml"),
                &format!("[dependencies]\n{bad}\n"),
            );
            assert!(manifest(&dir).is_err(), "{bad}");
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
