//! How `emit` writes a value.

use super::*;

impl Heap {
    /// What `emit` prints for the value in `words`.
    #[must_use]
    pub fn show(&self, shapes: &[Shape], shape: u32, words: &[u64]) -> String {
        let mut out = String::new();
        self.write(shapes, &mut out, &shapes[shape as usize], words, 0);
        out
    }

    pub(super) fn write(
        &self,
        shapes: &[Shape],
        out: &mut String,
        shape: &Shape,
        words: &[u64],
        depth: usize,
    ) {
        if depth > 16 || out.len() > 1 << 20 {
            out.push_str("...");
            return;
        }
        match shape {
            Shape::Int(t) if t.bits == 128 => {
                let v = u128::from(words[0]) | u128::from(words[1]) << 64;
                let _ = if t.signed {
                    write!(out, "{}", v.cast_signed())
                } else {
                    write!(out, "{v}")
                };
            }
            Shape::Quad => {
                let _ = write!(out, "{}", f64_of(words));
            }
            Shape::Identity => {
                out.push_str("{ format: ");
                self.write(shapes, out, &Shape::Str, words, depth + 1);
                out.push_str(" }");
            }
            Shape::File | Shape::Directory => {
                let paths = &self.paths[usize::from(matches!(shape, Shape::Directory))];
                if let Some(path) = paths.get(index(self.number(words[0]))) {
                    out.push_str(path);
                }
            }
            Shape::Handle(name) => out.push_str(name),
            Shape::Behind(inner) => {
                let words = self.lent(inner, words);
                self.write(shapes, out, inner, &words, depth);
            }
            Shape::Held(inner) => {
                if words[0] == 0 {
                    out.push_str("void");
                } else {
                    self.write(shapes, out, inner, &words[1..], depth);
                }
            }
            Shape::Maybe(inner) => {
                if words[0] == 0 {
                    out.push_str("void");
                } else {
                    self.write(shapes, out, inner, words, depth);
                }
            }
            Shape::Int(t) if t.signed => {
                let _ = write!(out, "{}", words[0].cast_signed());
            }
            Shape::Int(_) => {
                let _ = write!(out, "{}", words[0]);
            }
            Shape::Float => {
                let _ = write!(out, "{}", f64::from_bits(words[0]));
            }
            Shape::Bool => {
                let _ = write!(out, "{}", words[0] != 0);
            }
            Shape::Str => {
                let text = String::from_utf8_lossy(&self.bytes(words[0])).into_owned();
                let _ = if depth == 0 {
                    write!(out, "{text}")
                } else {
                    write!(out, "{text:?}")
                };
            }
            Shape::Bytes => {
                let b = self.bytes(words[0]);
                if b.iter().all(|c| c.is_ascii_graphic() || *c == b' ') {
                    let _ = write!(out, "b\"{}\"", String::from_utf8_lossy(&b));
                } else if b.len() <= 64 {
                    for byte in b {
                        let _ = write!(out, "{byte:02x}");
                    }
                } else {
                    let _ = write!(out, "{} bytes", b.len());
                }
            }
            Shape::List(item) => {
                out.push('[');
                for at in 0..self.len(words[0]) {
                    if at > 0 {
                        out.push_str(", ");
                    }
                    if out.len() > 1 << 20 {
                        break;
                    }
                    let element: Vec<u64> = (0..item.words())
                        .map(|w| self.get(words[0], at, w))
                        .collect();
                    self.write(shapes, out, item, &element, depth + 1);
                }
                out.push(']');
            }
            Shape::Option(inner, niche) => {
                if words[0] == 0 {
                    out.push_str("None");
                } else {
                    out.push_str("Some(");
                    let rest = if *niche { words } else { &words[1..] };
                    self.write(shapes, out, inner, rest, depth + 1);
                    out.push(')');
                }
            }
            Shape::Tuple(items) => {
                out.push('(');
                let mut at = 0;
                for (n, item) in items.iter().enumerate() {
                    if n > 0 {
                        out.push_str(", ");
                    }
                    self.write(shapes, out, item, &words[at..], depth + 1);
                    at += item.words();
                }
                out.push(')');
            }
            Shape::Struct(name, fields) => {
                out.push_str(name);
                if !name.is_empty() {
                    out.push(' ');
                }
                out.push_str("{ ");
                let mut at = 0;
                for (n, (field, item)) in fields.iter().enumerate() {
                    // What a `format` without `meta` reads has nothing to say.
                    if matches!(item, Shape::Struct(t, f) if t.is_empty() && f.is_empty()) {
                        continue;
                    }
                    if n > 0 {
                        out.push_str(", ");
                    }
                    let _ = write!(out, "{field}: ");
                    self.write(shapes, out, item, &words[at..], depth + 1);
                    at += item.words();
                }
                out.push_str(" }");
            }
            Shape::Variant(name, items) => {
                out.push_str(name);
                if items.is_empty() {
                    return;
                }
                let mut at = 1;
                out.push('(');
                for (n, item) in items.iter().enumerate() {
                    if n > 0 {
                        out.push_str(", ");
                    }
                    self.write(shapes, out, item, &words[at..], depth + 1);
                    at += item.words();
                }
                out.push(')');
            }
            Shape::Object => {
                let object = words[0];
                if let Layout::Fixed { shape, .. } = self.layouts[self.layout(object) as usize] {
                    let start = index(object) + 1;
                    let fields = &self.words[start..index(object) + self.size(object)];
                    self.write(shapes, out, &shapes[shape as usize], fields, depth);
                }
            }
        }
    }
}
