//! `lunitte fmt`.

use super::{EXIT_ERROR, ExitCode, Path, PathBuf, Write, fs, io};

/// The `.lun` files under `path`, or `path` itself. Links are not followed, and
/// build output and hidden directories are skipped.
pub(super) fn sources(path: &Path, found: &mut Vec<PathBuf>) -> io::Result<()> {
    if !fs::metadata(path)?.is_dir() {
        found.push(path.to_path_buf());
        return Ok(());
    }
    let mut entries = fs::read_dir(path)?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let name = entry.file_name();
        let kind = entry.file_type()?;
        if kind.is_dir() && name != "target" && !name.to_string_lossy().starts_with('.') {
            sources(&entry.path(), found)?;
        } else if kind.is_file() && Path::new(&name).extension().is_some_and(|e| e == "lun") {
            found.push(entry.path());
        }
    }
    Ok(())
}

/// Gives `path` new text through a second file, so it is never half written.
/// A link stays one: the file it leads to is the one replaced.
pub(super) fn replace(path: &Path, text: &str) -> io::Result<()> {
    // Only a link needs following, which WASI cannot do.
    let path = if fs::symlink_metadata(path)?.is_symlink() {
        path.canonicalize()?
    } else {
        path.to_path_buf()
    };
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let temporary = path.with_extension(format!("lun.{unique}.tmp"));
    // Never one that is already there, which could be a link to anything.
    let mut file = fs::File::create_new(&temporary)?;
    // WASI has no permissions to keep.
    let kept = if cfg!(target_family = "wasm") {
        Ok(())
    } else {
        fs::metadata(&path).and_then(|m| file.set_permissions(m.permissions()))
    };
    let written = kept
        .and_then(|()| file.write_all(text.as_bytes()))
        .and_then(|()| fs::rename(&temporary, &path));
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written
}

/// Formats one file in place, and says whether it was not formatted already.
/// `check` leaves it as it is.
pub(super) fn format_file(path: &Path, check: bool) -> Result<bool, String> {
    let source = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let tokens = lunitte_syntax::lex(&source).map_err(|e| e.to_string())?;
    // A program that does not parse is left alone.
    lunitte_syntax::parse(&tokens).map_err(|e| e.to_string())?;
    let formatted = lunitte_syntax::format(&source).map_err(|e| e.to_string())?;
    if formatted == source {
        return Ok(false);
    }
    if !check {
        replace(path, &formatted).map_err(|e| e.to_string())?;
    }
    Ok(true)
}

pub(super) fn run_fmt(paths: &[String], check: bool) -> ExitCode {
    let mut files = Vec::new();
    for path in paths {
        if let Err(err) = sources(Path::new(path), &mut files) {
            eprintln!("error: {path}: {err}");
            return ExitCode::from(EXIT_ERROR);
        }
    }
    let (mut unformatted, mut failed) = (false, false);
    for file in files {
        match format_file(&file, check) {
            Ok(changed) => {
                if changed {
                    say!("{}", file.display());
                    unformatted = true;
                }
            }
            Err(err) => {
                eprintln!("error: {}: {err}", file.display());
                failed = true;
            }
        }
    }
    if failed {
        ExitCode::from(EXIT_ERROR)
    } else {
        ExitCode::from(u8::from(check && unformatted))
    }
}
