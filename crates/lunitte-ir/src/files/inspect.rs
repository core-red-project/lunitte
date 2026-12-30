//! Inspecting and decoding a file.

use super::{
    Arc, Asking, BinarySession, Expr, ExprKind, Files, Frame, Heap, Kind, Length, LunitteError,
    MAX_READERS, Outcome, ParseError, Saved, Source, Value, answered, decode_at, field_spec,
    format_error, inspect_with, invalid,
};

impl Files {
    /// Whether the signature of the format is there. A file that cannot be
    /// read matches nothing.
    pub(super) fn matches(&mut self, file: u64, format: u32) -> bool {
        let Ok(id) = self.id(file) else {
            return false;
        };
        let sig = self
            .format_names
            .get(format as usize)
            .and_then(|n| self.formats.get(n))
            .and_then(|f| f.sig.clone());
        let (Some(sig), Ok(size)) = (sig, self.size(id)) else {
            return false;
        };
        let offset = match sig.offset {
            Some(Expr {
                kind: ExprKind::Int(v),
                ..
            }) => v,
            _ => 0,
        };
        sig.patterns.iter().any(|p| {
            let ExprKind::Bytes(p) = &p.kind else {
                return false;
            };
            let len = p.len() as u64;
            offset.checked_add(len).is_some_and(|end| end <= size)
                && self.read(id, offset, len).is_ok_and(|found| found == *p)
        })
    }

    pub(super) fn inspect(&mut self, file: u64, format: u32, form: u32) -> Outcome {
        const DECLARED: &[&str] = &["FormatError", "IoError"];
        let Some(form) = self.tables.forms.get(form as usize).cloned() else {
            return Outcome::Trap("no such type".to_owned());
        };
        let zeros = form.words();
        let id = match self.id(file) {
            Ok(id) => id,
            Err(e) => return self.raise(e, zeros),
        };
        let Some(decl) = self
            .format_names
            .get(format as usize)
            .and_then(|n| self.formats.get(n))
        else {
            return Outcome::Trap("unknown format".to_owned());
        };
        let mut session = match BinarySession::new(&self.host, id) {
            Ok(session) => session,
            Err(e) => return self.io(&e, zeros),
        };
        let asking = Asking::new(&self.tables.codecs, &mut self.frames);
        let report = inspect_with(&mut self.host, &mut session, decl, &self.formats, &asking);
        if let (Some(wanted), saved) = (asking.wanted.into_inner(), asking.saved.into_inner()) {
            return self.ask(wanted, saved, zeros);
        }
        let report = match report {
            Ok(report) => report,
            Err(e) => return self.fault(e, DECLARED, zeros),
        };
        // A typed value has every key of `meta`, or there is no value.
        if let Some(error) = invalid(decl.sig.is_some(), &report)
            .or_else(|| report.meta_errors.values().next().map(format_error))
        {
            return self.raise(error, zeros);
        }
        let entry = |(name, value): (String, Value)| (Arc::from(name.as_str()), value);
        let mut fields: Vec<(Arc<str>, Value)> =
            report.structure.fields.into_iter().map(entry).collect();
        let meta = report.meta.into_iter().map(entry).collect();
        fields.push((Arc::from("meta"), Value::Struct(meta)));
        let mut value = Value::Struct(fields);
        match self.fetch(file, id, 0, &mut value) {
            Ok(()) => Outcome::Built(form, value),
            Err(e) => self.fault(e, DECLARED, zeros),
        }
    }

    /// Leaves a read undone, its results zeros, until the codec has answered.
    pub(super) fn ask(
        &mut self,
        wanted: (usize, Vec<u8>),
        saved: Vec<Saved>,
        zeros: usize,
    ) -> Outcome {
        if let Some(frame) = self.frames.last_mut() {
            frame.wanted = Some(wanted);
            frame.saved = saved;
        }
        Outcome::Words(vec![0; 1 + zeros])
    }

    pub(super) fn codec_wanted(&mut self) -> Outcome {
        let Some((codec, input)) = self.frames.last_mut().and_then(|f| f.wanted.take()) else {
            self.frames.pop();
            return Outcome::Words(vec![0, 0]);
        };
        let length = input.len() as u64;
        let at = self.inputs.add(input);
        let file = self.add("codec input".to_owned(), Source::Input(at));
        let cursor = self.cursors.add((file, 0));
        if let Some(frame) = self.frames.last_mut() {
            frame.running = Some((codec, cursor, at, length));
        }
        Outcome::Handle(vec![codec as u64 + 1], Kind::Cursor, cursor)
    }

    /// Has `codec` decode `input` when the program asks what is wanted.
    pub fn want(&mut self, codec: usize, input: Vec<u8>) {
        self.frames.push(Frame {
            wanted: Some((codec, input)),
            ..Frame::default()
        });
    }

    /// What it answered.
    pub fn answer(&mut self) -> Option<Result<Value, ParseError>> {
        self.frames.pop()?.answer
    }

    /// What a trap says first: the codecs it happened in, outermost first.
    #[must_use]
    pub fn blame(&self) -> String {
        let running = self.frames.iter().filter_map(|f| f.running);
        // A codec inside itself is named once, with how many times.
        let mut chain: Vec<(&str, u32)> = Vec::new();
        for name in running.filter_map(|r| self.tables.codecs.get(r.0)) {
            match chain.last_mut() {
                Some((last, times)) if last == name => *times += 1,
                _ => chain.push((name, 1)),
            }
        }
        chain
            .into_iter()
            .map(|(name, times)| match times {
                1 => format!("in codec `{name}`: "),
                _ => format!("in codec `{name}` ({times} deep): "),
            })
            .collect()
    }

    /// `kind` says what `words` are, as `answer_kind` numbers it.
    pub(super) fn codec_supply(
        &mut self,
        heap: &Heap,
        kind: u32,
        error: u64,
        words: [u64; 2],
    ) -> Outcome {
        let Some((_, cursor, input, length)) =
            self.frames.last_mut().and_then(|f| f.running.take())
        else {
            return Outcome::Trap("no codec is running".to_owned());
        };
        if let Some(bytes) = self.inputs.get_mut(input) {
            *bytes = Vec::new();
        }
        let answer = if error != 0 {
            Err(ParseError::InvalidValue)
        } else if self.cursors.get(cursor).is_none_or(|c| c.1 != length) {
            // A codec must read all it was given.
            Err(ParseError::InvalidLength(Length(length)))
        } else {
            Ok(answered(heap, kind, &words))
        };
        if let Some(frame) = self.frames.last_mut() {
            frame.answer = Some(answer);
        }
        Outcome::Words(Vec::new())
    }

    pub(super) fn identify(&mut self, file: u64) -> Outcome {
        for format in 0..self.format_names.len() {
            if self.matches(file, format as u32) {
                return Outcome::Text(self.format_names[format].clone().into_bytes());
            }
        }
        Outcome::Text(b"unknown".to_vec())
    }

    /// Any error that is not about what the file holds stops the program.
    pub(super) fn report(&mut self, file: u64, format: u32, form: u32) -> Outcome {
        let Some(form) = self.tables.forms.get(form as usize).cloned() else {
            return Outcome::Trap("no such type".to_owned());
        };
        let id = match self.id(file) {
            Ok(id) => id,
            Err(e) => return Outcome::Trap(e.to_owned()),
        };
        let Some(decl) = self
            .format_names
            .get(format as usize)
            .and_then(|n| self.formats.get(n))
        else {
            return Outcome::Trap("unknown format".to_owned());
        };
        let asking = Asking::new(&self.tables.codecs, &mut self.frames);
        let found = BinarySession::new(&self.host, id)
            .map_err(LunitteError::from)
            .and_then(|mut session| {
                inspect_with(&mut self.host, &mut session, decl, &self.formats, &asking)
            });
        if let (Some(wanted), saved) = (asking.wanted.into_inner(), asking.saved.into_inner()) {
            return self.ask(wanted, saved, form.words());
        }
        let report = match found {
            Ok(report) => report,
            Err(e) => return Outcome::Trap(e.to_string()),
        };
        let failed = invalid(decl.sig.is_some(), &report);
        let error = failed
            .and_then(|name| self.tables.errors.iter().find(|e| e.name == name))
            .cloned();
        let entry = |(name, value): (String, Value)| (Arc::from(name.as_str()), value);
        // A file that is not a valid `format` has no key of its `meta`.
        let computed = if failed.is_none() {
            report.meta
        } else {
            std::collections::BTreeMap::default()
        };
        let mut meta = Value::Struct(computed.into_iter().map(entry).collect());
        match self.fetch(file, id, 0, &mut meta) {
            Ok(()) => Outcome::Reported(error, form, meta),
            Err(e) => Outcome::Trap(e.to_string()),
        }
    }

    /// `cursor.read::<T>()`: decodes a window of the file.
    pub(super) fn decode(
        &mut self,
        cursor: u64,
        wire: u32,
        form: u32,
        length: u64,
        advance: bool,
    ) -> Outcome {
        const DECLARED: &[&str] = &["ParseError", "BoundsError"];
        let (Some(form), Some(wire), Some(&(file, position))) = (
            self.tables.forms.get(form as usize).cloned(),
            self.tables.wires.get(wire as usize),
            self.cursors.get(cursor),
        ) else {
            return Outcome::Trap("no such cursor".to_owned());
        };
        let ty = wire.ty(length);
        let spec = field_spec(&ty);
        let zeros = form.words();
        let id = match self.id(file) {
            Ok(id) => id,
            Err(e) => return Outcome::Trap(e.to_owned()),
        };
        let mut session = match self.reader(file, id) {
            Ok(session) => session,
            Err(e) => return self.fault(e.into(), DECLARED, zeros),
        };
        session.set_base(position);
        let asking = Asking::new(&self.tables.codecs, &mut self.frames);
        let decoded = decode_at(
            &mut self.host,
            &mut session,
            &spec,
            0,
            &self.formats,
            &asking,
        );
        if self.readers.len() >= MAX_READERS {
            self.readers.remove(0);
        }
        self.readers.push(((file, id), session));
        if let (Some(wanted), saved) = (asking.wanted.into_inner(), asking.saved.into_inner()) {
            return self.ask(wanted, saved, zeros);
        }
        let (mut value, used) = match decoded {
            Ok(found) => found,
            Err(e) => return self.fault(e, DECLARED, zeros),
        };
        if let Err(e) = self.fetch(file, id, position, &mut value) {
            return self.fault(e, DECLARED, zeros);
        }
        if advance && let Some(cursor) = self.cursors.get_mut(cursor) {
            cursor.1 += used;
        }
        Outcome::Built(form, value)
    }
}
