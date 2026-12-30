//! What a `match` leaves out and which arms can never run, both asked as
//! whether a row of patterns is useful (Maranget's matrix decomposition).

#[derive(Debug, Clone)]
pub enum Pat {
    Wild,
    Ctor(String, Vec<Pat>),
    /// The integers from the first to the last, both included.
    Int(i128, i128),
    /// A string or byte string, by its spelling.
    Text(String),
    Or(Vec<Pat>),
}

/// A constructor's name and argument types.
pub type Ctor<T> = (String, Vec<T>);

/// The values a type has, as far as patterns can tell them apart.
pub enum Shape<T> {
    Ctors(Vec<Ctor<T>>),
    /// The smallest and the largest.
    Ints(i128, i128),
    /// Too many to enumerate.
    Open,
}

/// Whether some value matches `query` and none of `rows`.
pub fn useful<T: Clone>(
    rows: &[Vec<Pat>],
    query: &[Pat],
    types: &[T],
    shape: &dyn Fn(&T) -> Shape<T>,
) -> bool {
    let Some((first, rest)) = types.split_first() else {
        return rows.is_empty();
    };
    if let Pat::Or(all) = &query[0] {
        return all
            .iter()
            .any(|one| useful(rows, &headed(one, &query[1..]), types, shape));
    }
    let mut flat = Vec::new();
    for row in rows {
        flatten(&row[0], &row[1..], &mut flat);
    }
    let rows = &flat;
    // The rows that still apply once the first value is known to be one of
    // those `keep` accepts.
    let dropping = |keep: &dyn Fn(&Pat) -> bool| -> Vec<Vec<Pat>> {
        rows.iter()
            .filter(|row| matches!(row[0], Pat::Wild) || keep(&row[0]))
            .map(|row| row[1..].to_vec())
            .collect()
    };
    let constructed = |name: &str, args: &[T], sub: &[Pat]| {
        let specialized: Vec<Vec<Pat>> = rows
            .iter()
            .filter_map(|row| {
                let mut head = match &row[0] {
                    Pat::Wild => vec![Pat::Wild; args.len()],
                    Pat::Ctor(n, sub) if n == name && sub.len() == args.len() => sub.clone(),
                    _ => return None,
                };
                head.extend_from_slice(&row[1..]);
                Some(head)
            })
            .collect();
        let mut query_of = sub.to_vec();
        query_of.extend_from_slice(&query[1..]);
        let types: Vec<T> = args.iter().chain(rest).cloned().collect();
        useful(&specialized, &query_of, &types, shape)
    };
    // Cuts `lo..=hi` where a row starts or stops, so that every row covers each
    // piece entirely or not at all.
    let pieces = |lo: i128, hi: i128| {
        let mut cuts = vec![lo, hi + 1];
        for row in rows {
            if let Pat::Int(a, b) = row[0] {
                cuts.extend([a, b + 1].into_iter().filter(|c| *c > lo && *c <= hi));
            }
        }
        cuts.sort_unstable();
        cuts.dedup();
        cuts.windows(2).any(|w| {
            let left = dropping(&|p| matches!(p, Pat::Int(a, b) if *a <= w[0] && w[1] - 1 <= *b));
            useful(&left, &query[1..], rest, shape)
        })
    };
    match &query[0] {
        Pat::Ctor(name, sub) => match shape(first) {
            Shape::Ctors(all) => all
                .iter()
                .find(|c| &c.0 == name)
                .is_some_and(|(_, args)| constructed(name, args, sub)),
            _ => false,
        },
        Pat::Int(lo, hi) => pieces(*lo, *hi),
        Pat::Text(text) => {
            let left = dropping(&|p| matches!(p, Pat::Text(t) if t == text));
            useful(&left, &query[1..], rest, shape)
        }
        _ => {
            match shape(first) {
                // Splitting only when the rows tell values apart keeps the
                // recursion finite.
                Shape::Ctors(all)
                    if !all.is_empty()
                        && all.iter().all(|(name, _)| {
                            rows.iter()
                                .any(|r| matches!(&r[0], Pat::Ctor(n, _) if n == name))
                        }) =>
                {
                    all.iter()
                        .any(|(name, args)| constructed(name, args, &vec![Pat::Wild; args.len()]))
                }
                Shape::Ints(lo, hi) if rows.iter().any(|r| matches!(r[0], Pat::Int(..))) => {
                    pieces(lo, hi)
                }
                _ => useful(&dropping(&|_| false), &query[1..], rest, shape),
            }
        }
    }
}

fn headed(head: &Pat, tail: &[Pat]) -> Vec<Pat> {
    std::iter::once(head.clone())
        .chain(tail.iter().cloned())
        .collect()
}

/// One row for each alternative of the head.
fn flatten(head: &Pat, tail: &[Pat], out: &mut Vec<Vec<Pat>>) {
    match head {
        Pat::Or(all) => all.iter().for_each(|one| flatten(one, tail, out)),
        other => out.push(headed(other, tail)),
    }
}
