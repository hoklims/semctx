#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FlagValue<'a> {
    Present,
    Text(&'a str),
}

impl<'a> FlagValue<'a> {
    pub fn as_str(self) -> Option<&'a str> {
        match self {
            Self::Present => None,
            Self::Text(text) => Some(text),
        }
    }
}

#[derive(Debug, Default)]
pub struct ParsedArgs<'a> {
    positionals: Vec<&'a str>,
    flags: Vec<(&'a str, FlagValue<'a>)>,
    earlier: Vec<(&'a str, FlagValue<'a>)>,
    duplicate_flags: Vec<&'a str>,
}

impl<'a> ParsedArgs<'a> {
    pub fn positionals(&self) -> &[&'a str] {
        &self.positionals
    }

    pub fn flags(&self) -> &[(&'a str, FlagValue<'a>)] {
        &self.flags
    }

    pub fn duplicate_flags(&self) -> &[&'a str] {
        &self.duplicate_flags
    }

    /// Ordered occurrences for options that explicitly allow repetition.
    /// The scalar accessors and flags() retain their last-value contract.
    pub fn flag_values<'s>(&'s self, name: &'s str) -> impl Iterator<Item = FlagValue<'a>> + 's {
        self.earlier
            .iter()
            .filter_map(move |(key, value)| (*key == name).then_some(*value))
            .chain(self.flag(name))
    }

    pub fn flag_string(&self, name: &str) -> Option<&'a str> {
        self.flag(name).and_then(FlagValue::as_str)
    }

    pub fn flag_bool(&self, name: &str) -> bool {
        matches!(
            self.flag(name),
            Some(FlagValue::Present | FlagValue::Text("true"))
        )
    }

    fn flag(&self, name: &str) -> Option<FlagValue<'a>> {
        self.flags
            .iter()
            .find_map(|(key, value)| (*key == name).then_some(*value))
    }

    fn insert_flag(&mut self, name: &'a str, value: FlagValue<'a>) {
        if let Some((_, previous)) = self.flags.iter_mut().find(|(key, _)| *key == name) {
            self.earlier.push((name, *previous));
            *previous = value;
            self.duplicate_flags.push(name);
        } else {
            self.flags.push((name, value));
        }
    }
}

pub fn parse_args<'a>(argv: &[&'a str]) -> ParsedArgs<'a> {
    let mut parsed = ParsedArgs::default();
    let mut tokens = argv.iter().copied().peekable();
    while let Some(token) = tokens.next() {
        if let Some(body) = token.strip_prefix("--") {
            let (name, value) = match body.split_once('=') {
                Some((name, value)) => (name, FlagValue::Text(value)),
                None => (
                    body,
                    tokens
                        .next_if(|next| !next.starts_with('-'))
                        .map_or(FlagValue::Present, FlagValue::Text),
                ),
            };
            parsed.insert_flag(name, value);
        } else if let Some(name) = token.strip_prefix('-').filter(|name| !name.is_empty()) {
            parsed.insert_flag(name, FlagValue::Present);
        } else {
            parsed.positionals.push(token);
        }
    }
    parsed
        .duplicate_flags
        .sort_unstable_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
    parsed.duplicate_flags.dedup();
    parsed
}
