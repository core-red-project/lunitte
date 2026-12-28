//! Exhaustiveness of `match`, using Maranget's matrix decomposition.

#[derive(Debug, Clone)]
pub enum Pat {
    Wild,
    Ctor(String, Vec<Pat>),
    /// A literal of a type with too many values to enumerate.
    Literal,
}

/// A constructor's name and argument types.
pub type Ctor<T> = (String, Vec<T>);

/// Whether some row of `rows` matches every value of `types`.
/// `ctors` lists a type's constructors and their argument types, or `None`
/// when they cannot be enumerated.
pub fn exhaustive<T: Clone>(
    rows: &[Vec<Pat>],
    types: &[T],
    ctors: &dyn Fn(&T) -> Option<Vec<Ctor<T>>>,
) -> bool {
    let Some((first, rest)) = types.split_first() else {
        return !rows.is_empty();
    };
    let used = |name: &str| {
        rows.iter()
            .any(|r| matches!(&r[0], Pat::Ctor(n, _) if n == name))
    };
    // Splitting only when every constructor appears keeps recursion finite.
    if let Some(all) = ctors(first)
        && !all.is_empty()
        && all.iter().all(|(name, _)| used(name))
    {
        return all.iter().all(|(name, args)| {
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
            let types: Vec<T> = args.iter().chain(rest).cloned().collect();
            exhaustive(&specialized, &types, ctors)
        });
    }
    let defaults: Vec<Vec<Pat>> = rows
        .iter()
        .filter(|row| matches!(row[0], Pat::Wild))
        .map(|row| row[1..].to_vec())
        .collect();
    exhaustive(&defaults, rest, ctors)
}
