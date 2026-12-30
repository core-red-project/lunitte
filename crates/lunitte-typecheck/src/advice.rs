//! What to say beside an error: a `note` states a fact, a `help` what to do.

use crate::checker::TypeError;

/// The note and the help of `error`, from what it holds.
pub(crate) fn advice(error: &TypeError) -> (Option<String>, Option<String>) {
    match error {
        TypeError::ImmutableMutation(name) => (
            None,
            Some(format!("declare it with `let mut {name}` to change it")),
        ),
        TypeError::MissingCapability { function, required } => (
            Some("a function touches only what its signature declares".to_owned()),
            Some(format!("add `with {required}` to `{function}`")),
        ),
        TypeError::TryWithoutErrorSpec { function } => (
            None,
            Some(format!(
                "declare the errors `{function}` raises after its return type, as in `! IoError`"
            )),
        ),
        TypeError::Invalid { message, .. } => (range(message), None),
        _ => (None, None),
    }
}

/// The range of the integer type a value does not fit in.
fn range(message: &str) -> Option<String> {
    let name = message
        .split_once("does not fit in `")?
        .1
        .split('`')
        .next()?;
    let bits: u32 = name
        .get(1..)?
        .parse()
        .ok()
        .filter(|b| (1..=64).contains(b))?;
    let (low, high) = match name.as_bytes()[0] {
        b'u' => (0, (1_i128 << bits) - 1),
        b'i' => (-(1_i128 << (bits - 1)), (1_i128 << (bits - 1)) - 1),
        _ => return None,
    };
    Some(format!("`{name}` holds {low} to {high}"))
}

/// The name among `known` that `name` is most likely a misspelling of.
pub(crate) fn closest<'a>(name: &str, known: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    // A third of the letters, so that short names are not guessed at.
    let allowed = name.chars().count().div_ceil(3);
    known
        .map(|candidate| (distance(name, candidate), candidate))
        .filter(|(d, candidate)| *d > 0 && *d <= allowed && candidate.len() > 1)
        .min()
        .map(|(_, candidate)| candidate)
}

/// Letters to add, drop, change or swap with the next to turn `a` into `b`.
fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut rows = vec![vec![0; b.len() + 1]; a.len() + 1];
    for (i, row) in rows.iter_mut().enumerate() {
        row[0] = i;
    }
    rows[0] = (0..=b.len()).collect();
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let change = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (rows[i - 1][j - 1] + change)
                .min(rows[i - 1][j] + 1)
                .min(rows[i][j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(rows[i - 2][j - 2] + 1);
            }
            rows[i][j] = best;
        }
    }
    rows[a.len()][b.len()]
}

#[cfg(test)]
mod tests {
    use super::{closest, range};

    #[test]
    fn a_misspelled_name_is_guessed() {
        let known = ["count", "counter", "total"];
        let guess = |name| closest(name, known.into_iter());
        assert_eq!(guess("cuont"), Some("count"));
        assert_eq!(guess("totl"), Some("total"));
        assert_eq!(guess("x"), None);
        assert_eq!(
            range("`70000` does not fit in `i8`").as_deref(),
            Some("`i8` holds -128 to 127")
        );
    }
}
