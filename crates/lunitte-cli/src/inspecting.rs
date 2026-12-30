//! `lunitte inspect`.

use super::{
    BinarySession, CapSet, EXIT_ERROR, EXIT_INVALID, ExitCode, FormatRegistry, HostAdapter, Item,
    NativeHost, OpenMode, Problem, UserCodecs, Value, Write, inspect_with, load, quad_to_f64,
};

pub(super) fn run_inspect(spec_path: &str, format_name: &str, target_path: &str) -> ExitCode {
    let (program, facts) = match load(spec_path) {
        Ok(loaded) => (loaded.program, loaded.facts),
        Err(code) => return code,
    };
    let lowered = match lunitte_ir::lower_codecs(&program, &facts) {
        Ok(lowered) => lowered,
        Err(err) => {
            let problem = Problem::new(err.module, err.span, err.code, err.message);
            eprint!("{}", problem.show(spec_path));
            return ExitCode::from(EXIT_ERROR);
        }
    };
    let codecs = UserCodecs::new(&lowered);
    let mut registry = FormatRegistry::new();
    for item in program.items {
        if let Item::Format(decl) = item {
            registry.register(decl);
        }
    }
    let Some(format_decl) = registry.get(format_name) else {
        eprintln!("error: format `{format_name}` not found in `{spec_path}`");
        return ExitCode::from(EXIT_ERROR);
    };

    let mut host = NativeHost::new();
    let mut caps = CapSet::new();
    caps.grant_read(target_path);

    let id = match host.open(target_path, OpenMode::ReadOnly, &caps) {
        Ok(id) => id,
        Err(err) => {
            eprintln!("i/o error opening `{target_path}`: {err}");
            return ExitCode::from(EXIT_ERROR);
        }
    };
    let report = BinarySession::new(&host, id)
        .map_err(Into::into)
        .and_then(|mut session| {
            inspect_with(&mut host, &mut session, format_decl, &registry, &codecs)
        });
    let _ = host.close(id);
    let _ = std::io::stdout().write_all(&codecs.take_output());
    if let Some(trap) = codecs.take_trap() {
        eprintln!("trap: {trap}");
        return ExitCode::from(EXIT_ERROR);
    }

    let report = match report {
        Ok(report) => report,
        Err(err) => {
            eprintln!("inspect error: {err}");
            return ExitCode::from(EXIT_ERROR);
        }
    };

    say!("file: {target_path} ({} bytes)", report.size.0);
    say!(
        "identity: format={} matched={}",
        report.identity.format_name,
        report.identity.matched
    );
    say!("structure: ok={}", report.structure.ok);
    if let (Some(err), Some(at)) = (&report.structure.error, &report.structure.failed_at) {
        say!("structure_error: at `{at}`: {err}");
    }
    for (key, value) in &report.meta {
        say!("meta.{key}: {}", format_value(value));
    }
    for (key, error) in &report.meta_errors {
        say!("meta.{key}: error: {error}");
    }

    let identity_ok = format_decl.sig.is_none() || report.identity.matched;
    if identity_ok && report.structure.ok && report.meta_errors.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(EXIT_INVALID)
    }
}

pub(super) fn format_value(val: &Value) -> String {
    match val {
        Value::Int(n) => n.to_string(),
        Value::Wide(n) => n.to_string(),
        Value::Float(bits) => f64::from_bits(*bits).to_string(),
        Value::Quad(bits) => quad_to_f64(*bits).to_string(),
        Value::Str(s) => printable(s),
        Value::Bool(b) => b.to_string(),
        Value::Bytes(b) if b.iter().all(|c| c.is_ascii_graphic() || *c == b' ') => {
            format!("\"{}\"", String::from_utf8_lossy(b))
        }
        Value::Bytes(b) => format!("{} bytes", b.len()),
        Value::Blob { len, .. } | Value::Range { len, .. } => format!("{len} bytes"),
        Value::Struct(m) => format!("struct({} fields)", m.len()),
        Value::List(l) => format!("list({} items)", l.len()),
    }
}

/// Text from a file being inspected, which must not command the terminal.
pub(super) fn printable(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            c if c.is_control() => c.escape_default().to_string(),
            c => c.to_string(),
        })
        .collect()
}
