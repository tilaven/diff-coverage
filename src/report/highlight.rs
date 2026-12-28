//! Finds the parts of source code that a report can color. It knows only what most languages
//! have in common, so it is small and fast, and it guesses where a real parser would not.

use std::borrow::Cow;
use std::ops::Range;

use memchr::memchr2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Keyword,
    String,
    Comment,
    Number,
}

/// A part of a line, in bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub range: Range<usize>,
}

/// Reads the lines of one file, in order from the first one.
pub struct Highlighter {
    language: &'static Language,
    keywords: KeywordIndex,
    /// The ASCII characters that need a closer look, by their code.
    is_special: [bool; 128],
    /// The bytes that start what can go on in the next line, see `skip_line`.
    is_opener: [bool; 256],
    state: State,
    /// The word that ends the heredoc whose text comes in the next lines.
    heredoc: Option<String>,
    /// Whether a `/` starts a regex here. Otherwise it divides.
    is_regex_next: bool,
    /// Set once a `/` turned out to have no end in this line. Searching for the end of each
    /// later one too would take too long.
    has_no_more_regexes: bool,
    /// The tokens of the last line, kept to use the memory again.
    tokens: Vec<Token>,
}

/// What the next byte is part of.
enum State {
    Code,
    String(StringRule),
    /// How many block comments are open.
    Comment(usize),
    /// The text around the `<?php ... ?>` parts of a PHP file.
    Markup,
}

impl Highlighter {
    /// Returns `None` if the language is not known from the file extension.
    pub fn for_path(path: &str) -> Option<Self> {
        let name = path.rsplit(['/', '\\']).next()?;
        let extension = name.rsplit_once('.')?.1.to_ascii_lowercase();
        let language = LANGUAGES
            .iter()
            .find(|language| language.extensions.contains(&extension.as_str()))?;
        let state = if language.has_markup {
            State::Markup
        } else {
            State::Code
        };
        Some(Self {
            language,
            keywords: KeywordIndex::new(language.keywords),
            is_special: language.special_characters(),
            is_opener: language.openers(),
            state,
            heredoc: None,
            is_regex_next: false,
            has_no_more_regexes: false,
            tokens: Vec::new(),
        })
    }

    /// Reads a line whose tokens are not needed, only what it means for the lines after it.
    pub fn skip_line(&mut self, text: &str) {
        // Only a block comment, a string, a heredoc or the text around PHP code goes on in
        // the next line. Most lines of code start none of them, and need not be read.
        let is_code = matches!(self.state, State::Code) && self.heredoc.is_none();
        let has_opener = |text: &str| text.bytes().any(|byte| self.is_opener[usize::from(byte)]);
        if !is_code || has_opener(text) {
            self.line(text);
        }
    }

    /// Returns the tokens of the next line in order. `text` has no line end.
    pub fn line(&mut self, text: &str) -> &[Token] {
        self.tokens.clear();
        let mut position = self.read_heredoc(text);
        if position > 0 {
            let range = 0..position;
            self.tokens.push(Token {
                kind: TokenKind::String,
                range,
            });
        }

        self.is_regex_next = true;
        self.has_no_more_regexes = !self.language.has_regexes;
        while position < text.len() {
            let start = position;
            let kind;
            (kind, position) = match &self.state {
                State::Code => self.read_code(text, start),
                State::String(_) => (Some(TokenKind::String), self.read_string(text, start)),
                State::Comment(_) => (Some(TokenKind::Comment), self.read_comment(text, start)),
                State::Markup => (None, self.read_markup(text, start)),
            };
            if let Some(kind) = kind {
                let range = start..position;
                self.tokens.push(Token { kind, range });
            }
        }

        if let State::String(rule) = &self.state {
            // A backslash at the end of the line continues any string.
            let backslashes = text.len() - text.trim_end_matches('\\').len();
            let is_continued = rule.has_escapes && backslashes % 2 == 1;
            if !rule.is_multiline && !is_continued {
                self.state = State::Code;
            }
        }
        &self.tokens
    }

    /// Returns the end of the heredoc text in this line, 0 if there is none.
    fn read_heredoc(&mut self, text: &str) -> usize {
        let Some(word) = &self.heredoc else {
            return 0;
        };
        let line = text.trim_start();
        let is_end = line
            .strip_prefix(word.as_str())
            .is_some_and(|after| !after.starts_with(is_word_char));
        if !is_end {
            return text.len();
        }
        let end = text.len() - line.len() + word.len();
        self.heredoc = None;
        end
    }

    /// Reads one token, or one piece of code without a color. Returns its end.
    fn read_code(&mut self, text: &str, start: usize) -> (Option<TokenKind>, usize) {
        let language = self.language;
        let rest = &text[start..];
        let Some(&byte) = rest.as_bytes().first() else {
            return (None, text.len());
        };
        // Nearly all code is names, spaces and simple punctuation, so these come first.
        if byte == b' ' {
            let spaces = rest.bytes().take_while(|&byte| byte == b' ').count();
            return (None, start + spaces);
        }
        if is_ascii_word_char(byte) {
            return self.read_word(text, start);
        }
        if self.is_special.get(usize::from(byte)) == Some(&false) {
            self.is_regex_next = !matches!(byte, b')' | b']' | b'}');
            return (None, start + 1);
        }
        let Some(first) = rest.chars().next() else {
            return (None, text.len());
        };
        if first.is_whitespace() {
            return (None, start + first.len_utf8());
        }
        if is_word_char(first) {
            return self.read_word(text, start);
        }

        if language.has_markup && rest.starts_with("?>") {
            self.state = State::Markup;
            return (None, start + 2);
        }
        if language.starts_line_comment(text, start) {
            let end = if language.has_markup {
                rest.find("?>")
            } else {
                None
            };
            let end = end.map_or(text.len(), |length| start + length);
            return (Some(TokenKind::Comment), end);
        }
        if language.starts_block_comment(text, start) {
            self.state = State::Comment(0);
            return (Some(TokenKind::Comment), self.read_comment(text, start));
        }

        let could_be_regex = self.is_regex_next;
        self.is_regex_next = false;
        if let Some((open_length, rule)) = language.string_start(rest) {
            self.state = State::String(rule);
            let end = self.read_string(text, start + open_length);
            return (Some(TokenKind::String), end);
        }
        if first == '/' && could_be_regex && !self.has_no_more_regexes {
            if let Some(length) = regex_length(rest) {
                return (Some(TokenKind::String), start + length);
            }
            self.has_no_more_regexes = true;
        }
        // The `'` is one of a lifetime. A `$`, `@` or `#` belongs to the name after it, so
        // `$class` is no keyword.
        if matches!(first, '\'' | '$' | '@' | '#') {
            return self.read_name(text, start);
        }
        if first == '<' {
            let count = rest.len() - rest.trim_start_matches('<').len();
            if let Some(word) = language.heredoc_word(count, &rest[count..]) {
                self.heredoc = Some(word.to_string());
            }
            return (None, start + count);
        }
        if first == '\\' {
            // Also skips the character that it escapes, which may be a quote.
            let escaped = rest[1..].chars().next().map_or(0, char::len_utf8);
            return (None, start + 1 + escaped);
        }
        self.is_regex_next = true;
        (None, start + first.len_utf8())
    }

    /// Reads what starts with a letter, a digit or `_`.
    fn read_word(&mut self, text: &str, start: usize) -> (Option<TokenKind>, usize) {
        let rest = &text[start..];
        self.is_regex_next = false;
        if let Some((open_length, rule)) = self.language.raw_string_start(rest) {
            self.state = State::String(rule);
            let end = self.read_string(text, start + open_length);
            return (Some(TokenKind::String), end);
        }
        if rest.starts_with(|ch: char| ch.is_ascii_digit()) {
            let length = number_length(rest, self.language.has_quotes_in_numbers);
            return (Some(TokenKind::Number), start + length);
        }
        self.read_name(text, start)
    }

    /// Reads a name or a keyword. Its first character can be any one.
    fn read_name(&mut self, text: &str, start: usize) -> (Option<TokenKind>, usize) {
        let language = self.language;
        let first_length = text[start..].chars().next().map_or(0, char::len_utf8);
        let end = start + first_length + word_length(&text[start + first_length..]);
        let name = &text[start..end];
        let is_member = text[..start].ends_with(language.member_access)
            // Two dots are a range or a spread.
            && !text[..start].ends_with("..");
        if is_member || !self.keywords.contains(name) {
            return (None, end);
        }
        self.is_regex_next = !matches!(name, "this" | "super" | "self" | "end");
        (Some(TokenKind::Keyword), end)
    }

    /// Returns the end of the string in this line, looking for it from `position` on.
    fn read_string(&mut self, text: &str, mut position: usize) -> usize {
        let State::String(rule) = &self.state else {
            return position;
        };
        let close_start = rule.close.as_bytes()[0];
        // Goes from one byte that can matter to the next.
        while let Some(length) = text
            .as_bytes()
            .get(position..)
            .and_then(|rest| memchr2(close_start, b'\\', rest))
        {
            position += length;
            let rest = &text.as_bytes()[position..];
            if rule.has_escapes && rest[0] == b'\\' {
                position += 2;
            } else if !rule.has_escapes && rule.close == "\"" && rest.starts_with(b"\"\"") {
                // How C# writes a quote in `@"..."`.
                position += 2;
            } else if rest.starts_with(rule.close.as_bytes()) {
                position += rule.close.len();
                if rule.close == "\"\"\"" {
                    // More quotes than three: the first ones are part of the text.
                    position += rest[3..].iter().take_while(|&&byte| byte == b'"').count();
                }
                self.state = State::Code;
                return position;
            } else {
                position += 1;
            }
        }
        text.len()
    }

    /// Returns the end of the block comment in this line.
    fn read_comment(&mut self, text: &str, mut position: usize) -> usize {
        let (State::Comment(depth), Some((open, close))) =
            (&mut self.state, self.language.block_comment)
        else {
            return position;
        };
        let (open_start, close_start) = (open.as_bytes()[0], close.as_bytes()[0]);
        // Goes from one byte that can matter to the next.
        while let Some(length) = memchr2(open_start, close_start, &text.as_bytes()[position..]) {
            position += length;
            let rest = &text.as_bytes()[position..];
            if rest.starts_with(open.as_bytes()) && (*depth == 0 || self.language.nests_comments) {
                *depth += 1;
                position += open.len();
            } else if rest.starts_with(close.as_bytes()) {
                *depth -= 1;
                position += close.len();
                if *depth == 0 {
                    self.state = State::Code;
                    return position;
                }
            } else {
                position += 1;
            }
        }
        text.len()
    }

    fn read_markup(&mut self, text: &str, start: usize) -> usize {
        match text[start..].find("<?") {
            Some(length) => {
                self.state = State::Code;
                start + length + 2
            }
            None => text.len(),
        }
    }
}

fn is_word_char(ch: char) -> bool {
    ch == '_' || ch.is_alphanumeric()
}

fn is_ascii_word_char(byte: u8) -> bool {
    byte == b'_' || byte.is_ascii_alphanumeric()
}

fn word_length(text: &str) -> usize {
    // Nearly all words are ASCII, where a look at the bytes is enough.
    match text.bytes().position(|byte| !is_ascii_word_char(byte)) {
        Some(end) if text.as_bytes()[end].is_ascii() => return end,
        None => return text.len(),
        Some(_) => {}
    }
    text.find(|ch| !is_word_char(ch)).unwrap_or(text.len())
}

/// The length of the number at the start of `text`, with its suffix, as in `0xFFu8` or `1.5e-3`.
fn number_length(text: &str, has_quotes: bool) -> usize {
    let bytes = text.as_bytes();
    let is_hex = text.starts_with("0x") || text.starts_with("0X");
    let mut end = 1;
    while let Some(&byte) = bytes.get(end) {
        let next = bytes.get(end + 1);
        let is_part = match byte {
            b'.' => next.is_some_and(u8::is_ascii_digit),
            b'\'' => has_quotes && next.is_some_and(u8::is_ascii_alphanumeric),
            b'+' | b'-' => {
                !is_hex
                    && matches!(bytes[end - 1], b'e' | b'E')
                    && next.is_some_and(u8::is_ascii_digit)
            }
            _ => byte == b'_' || byte.is_ascii_alphanumeric(),
        };
        if !is_part {
            break;
        }
        end += 1;
    }
    end
}

/// The length of the regex literal at the start of `text`, `None` if it has no end.
fn regex_length(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut is_in_class = false;
    let mut position = 1;
    while position < bytes.len() {
        match bytes[position] {
            b'\\' => position += 1,
            b'[' => is_in_class = true,
            b']' => is_in_class = false,
            b'/' if !is_in_class => {
                let flags = &bytes[position + 1..];
                let flags = flags.iter().take_while(|byte| byte.is_ascii_alphabetic());
                return Some(position + 1 + flags.count());
            }
            _ => {}
        }
        position += 1;
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StringRule {
    open: &'static str,
    close: Cow<'static, str>,
    has_escapes: bool,
    is_multiline: bool,
}

/// A string that ends in its line, with backslash escapes.
const fn string(quote: &'static str) -> StringRule {
    StringRule {
        open: quote,
        close: Cow::Borrowed(quote),
        has_escapes: true,
        is_multiline: false,
    }
}

/// A string of any number of lines, with backslash escapes.
const fn multiline(open: &'static str, close: &'static str) -> StringRule {
    StringRule {
        open,
        close: Cow::Borrowed(close),
        has_escapes: true,
        is_multiline: true,
    }
}

/// A string of any number of lines in which a backslash means nothing.
const fn verbatim(open: &'static str, close: &'static str) -> StringRule {
    StringRule {
        open,
        close: Cow::Borrowed(close),
        has_escapes: false,
        is_multiline: true,
    }
}

/// Strings that end with something that their start chooses.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RawStrings {
    None,
    /// `r#"..."#` with any number of `#`
    Rust,
    /// `#"..."#` with any number of `#`
    Swift,
    /// `R"name(...)name"`
    Cpp,
}

/// Finds out quickly whether a name is a keyword. Most are not.
struct KeywordIndex {
    keywords: &'static [&'static str],
    /// The keywords that start with each ASCII character.
    by_first: [KeywordGroup; 128],
}

#[derive(Clone, Copy, Default)]
struct KeywordGroup {
    /// Where the first one is in `keywords`.
    start: usize,
    /// The lengths of all of them, one bit for each.
    lengths: u32,
}

impl KeywordIndex {
    fn new(keywords: &'static [&'static str]) -> Self {
        let mut by_first = [KeywordGroup::default(); 128];
        for (index, keyword) in keywords.iter().enumerate() {
            let group = &mut by_first[usize::from(keyword.as_bytes()[0])];
            if group.lengths == 0 {
                group.start = index;
            }
            group.lengths |= 1 << keyword.len();
        }
        Self { keywords, by_first }
    }

    fn contains(&self, name: &str) -> bool {
        let first = name.bytes().next().map_or(0, usize::from);
        let group = self.by_first.get(first).copied().unwrap_or_default();
        name.len() < 32
            && group.lengths & (1 << name.len()) != 0
            && self.keywords[group.start..].contains(&name)
    }
}

struct Language {
    extensions: &'static [&'static str],
    /// Those with the same first character are next to each other.
    keywords: &'static [&'static str],
    line_comments: &'static [&'static str],
    block_comment: Option<(&'static str, &'static str)>,
    nests_comments: bool,
    /// Where one starts like another, the longer one comes first.
    strings: &'static [StringRule],
    raw_strings: RawStrings,
    /// `'a'` is a character, but `'a` is a name.
    has_lifetimes: bool,
    has_regexes: bool,
    /// `1'000'000`
    has_quotes_in_numbers: bool,
    /// How many `<` start a heredoc, and whether spaces may follow them.
    heredoc: Option<(usize, bool)>,
    /// What comes before a name that is no keyword even if it looks like one.
    member_access: &'static str,
    /// Whether the code is between `<?` and `?>`.
    has_markup: bool,
    /// Whether a `#` inside a word, as in `$#` or `${name#prefix}`, starts no comment.
    has_hash_in_words: bool,
}

impl Language {
    /// All ASCII characters but letters, digits, `_` and those that never start or change
    /// anything, such as `(` or `,`.
    fn special_characters(&self) -> [bool; 128] {
        let block_comment = self.block_comment.map(|(open, _)| open);
        let opens = self.strings.iter().map(|rule| rule.open);
        let mut is_special = [false; 128];
        // What `read_code` looks for in any language.
        let general = "\t\n\x0b\x0c\r?#/'$@<\\".bytes();
        let own = opens
            .chain(self.line_comments.iter().copied())
            .chain(block_comment)
            .map(|open| open.as_bytes()[0]);
        for byte in general.chain(own) {
            is_special[usize::from(byte)] = true;
        }
        is_special
    }

    /// The first bytes of all that can go on in the next line.
    fn openers(&self) -> [bool; 256] {
        let strings = self.strings.iter().map(|rule| rule.open);
        let comment = self.block_comment.map(|(open, _)| open);
        let heredoc = self.heredoc.map(|_| "<");
        let code_end = self.has_markup.then_some("?>");
        // Every raw string has a `"`.
        let openers = strings.chain(["\""]).chain(comment).chain(heredoc);
        let mut is_opener = [false; 256];
        for open in openers.chain(code_end) {
            is_opener[usize::from(open.as_bytes()[0])] = true;
        }
        is_opener
    }

    fn starts_line_comment(&self, text: &str, start: usize) -> bool {
        let rest = &text[start..];
        if !self.line_comments.iter().any(|open| rest.starts_with(open)) {
            return false;
        }
        if self.has_hash_in_words {
            let before = text[..start].chars().next_back();
            return before.is_none_or(|ch| ch.is_whitespace() || ";&|()`".contains(ch));
        }
        // `#[...]` is an attribute in PHP.
        !(self.has_markup && rest.starts_with("#["))
    }

    fn starts_block_comment(&self, text: &str, start: usize) -> bool {
        self.block_comment.is_some_and(|(open, _)| {
            // `=begin` of Ruby has to be at the start of the line.
            text[start..].starts_with(open) && (start == 0 || !open.starts_with('='))
        })
    }

    /// The length of the opening quote at the start of `text`, and the rest of its string.
    fn string_start(&self, text: &str) -> Option<(usize, StringRule)> {
        if let Some(raw) = self.raw_string_start(text) {
            return Some(raw);
        }
        if self.has_lifetimes && text.starts_with('\'') {
            let mut chars = text[1..].chars();
            if chars.next() != Some('\\') && chars.next() != Some('\'') {
                return None;
            }
        }
        let rule = self
            .strings
            .iter()
            .find(|rule| text.starts_with(rule.open))?;
        Some((rule.open.len(), rule.clone()))
    }

    fn raw_string_start(&self, text: &str) -> Option<(usize, StringRule)> {
        /// A limit, so that a line of nothing but `#` is not read again for each of them.
        const MAX_LENGTH: usize = 20;
        let raw = |open_length: usize, close: String| {
            let mut rule = verbatim("", "");
            rule.close = Cow::Owned(close);
            Some((open_length, rule))
        };

        let is_rust = self.raw_strings == RawStrings::Rust;
        match self.raw_strings {
            RawStrings::None => None,
            RawStrings::Rust | RawStrings::Swift => {
                let hashes_and_more = if is_rust {
                    text.strip_prefix(['b', 'c'])
                        .unwrap_or(text)
                        .strip_prefix('r')?
                } else {
                    text
                };
                let bytes = hashes_and_more.bytes().take(MAX_LENGTH);
                let count = bytes.take_while(|&byte| byte == b'#').count();
                if count == 0 && !is_rust {
                    return None;
                }
                let quotes = if !is_rust && hashes_and_more[count..].starts_with("\"\"\"") {
                    "\"\"\""
                } else {
                    "\""
                };
                let content = hashes_and_more[count..].strip_prefix(quotes)?;
                let close = format!("{quotes}{}", "#".repeat(count));
                raw(text.len() - content.len(), close)
            }
            RawStrings::Cpp => {
                let name = text.strip_prefix("R\"")?;
                let length = name
                    .bytes()
                    .take(MAX_LENGTH)
                    .position(|byte| byte == b'(')?;
                raw(length + 3, format!("){}\"", &name[..length]))
            }
        }
    }

    /// The word that ends the heredoc which starts with `count` times `<` and `text`.
    fn heredoc_word<'a>(&self, count: usize, text: &'a str) -> Option<&'a str> {
        let (expected_count, allows_spaces) = self.heredoc?;
        if count != expected_count {
            return None;
        }
        let mut text = text.trim_start_matches(['-', '~']);
        if allows_spaces {
            text = text.trim_start_matches(' ');
        }
        let word = text.trim_start_matches(['"', '\'', '\\']);
        let word = &word[..word_length(word)];
        // Another word is more likely a variable, as in `1 << bits`.
        let is_quoted = text.starts_with(['"', '\'', '\\']) && !word.is_empty();
        let is_upper_case = word.starts_with(|ch: char| ch == '_' || ch.is_ascii_uppercase());
        (is_quoted || is_upper_case).then_some(word)
    }
}

/// What most languages have. The languages below name what is different.
const C_LIKE: Language = Language {
    extensions: &[],
    keywords: &[],
    line_comments: &["//"],
    block_comment: Some(("/*", "*/")),
    nests_comments: false,
    strings: &[string("\""), string("'")],
    raw_strings: RawStrings::None,
    has_lifetimes: false,
    has_regexes: false,
    has_quotes_in_numbers: false,
    heredoc: None,
    member_access: ".",
    has_markup: false,
    has_hash_in_words: false,
};

#[rustfmt::skip]
static LANGUAGES: &[Language] = &[
    // Rust
    Language {
        extensions: &["rs"],
        keywords: &[
            "Self", "as", "async", "await", "bool", "break", "char", "const", "continue", "crate",
            "dyn", "else", "enum", "extern", "f32", "f64", "false", "fn", "for", "i128", "i16",
            "i32", "i64", "i8", "if", "impl", "in", "isize", "let", "loop", "match", "mod", "move",
            "mut", "pub", "ref", "return", "self", "static", "str", "struct", "super", "trait",
            "true", "type", "u128", "u16", "u32", "u64", "u8", "unsafe", "use", "usize", "where",
            "while",
        ],
        nests_comments: true,
        strings: &[multiline("\"", "\""), string("'")],
        raw_strings: RawStrings::Rust,
        has_lifetimes: true,
        ..C_LIKE
    },
    // Python
    Language {
        extensions: &["py", "pyi"],
        keywords: &[
            "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class",
            "continue", "def", "del", "elif", "else", "except", "finally", "for", "from", "global",
            "if", "import", "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise",
            "return", "try", "while", "with", "yield",
        ],
        line_comments: &["#"],
        block_comment: None,
        strings: &[multiline("\"\"\"", "\"\"\""), multiline("'''", "'''"), string("\""), string("'")],
        ..C_LIKE
    },
    // JavaScript and TypeScript
    Language {
        extensions: &["js", "jsx", "mjs", "cjs", "ts", "tsx", "mts", "cts"],
        keywords: &[
            "abstract", "as", "async", "await", "boolean", "break", "case", "catch", "class",
            "const", "continue", "debugger", "declare", "default", "delete", "do", "else", "enum",
            "export", "extends", "false", "finally", "for", "from", "function", "if", "implements",
            "import", "in", "instanceof", "interface", "keyof", "let", "namespace", "never", "new",
            "null", "number", "of", "private", "protected", "public", "readonly", "return",
            "static", "string", "super", "switch", "this", "throw", "true", "try", "typeof",
            "undefined", "unknown", "var", "void", "while", "with", "yield",
        ],
        strings: &[multiline("`", "`"), string("\""), string("'")],
        has_regexes: true,
        ..C_LIKE
    },
    // Java
    Language {
        extensions: &["java"],
        keywords: &[
            "@interface", "abstract", "assert", "boolean", "break", "byte", "case", "catch",
            "char", "class", "continue", "default", "do", "double", "else", "enum", "extends",
            "false", "final", "finally", "float", "for", "if", "implements", "import",
            "instanceof", "int", "interface", "long", "native", "new", "null", "package",
            "private", "protected", "public", "return", "short", "static", "strictfp", "super",
            "switch", "synchronized", "this", "throw", "throws", "transient", "true", "try", "var",
            "void", "volatile", "while",
        ],
        strings: &[multiline("\"\"\"", "\"\"\""), string("\""), string("'")],
        ..C_LIKE
    },
    // Kotlin
    Language {
        extensions: &["kt", "kts"],
        keywords: &[
            "abstract", "as", "break", "by", "catch", "class", "companion", "const", "constructor",
            "continue", "data", "do", "else", "enum", "false", "final", "finally", "for", "fun",
            "if", "import", "in", "init", "inline", "interface", "internal", "is", "lateinit",
            "null", "object", "open", "override", "package", "private", "protected", "public",
            "return", "sealed", "super", "suspend", "this", "throw", "true", "try", "typealias",
            "val", "var", "vararg", "when", "where", "while",
        ],
        nests_comments: true,
        // Names in backquotes are often sentences.
        strings: &[verbatim("\"\"\"", "\"\"\""), string("\""), string("'"), string("`")],
        ..C_LIKE
    },
    // Scala
    Language {
        extensions: &["scala", "sc"],
        keywords: &[
            "abstract", "case", "catch", "class", "def", "do", "else", "enum", "extends", "false",
            "final", "finally", "for", "given", "if", "implicit", "import", "lazy", "match", "new",
            "null", "object", "override", "package", "private", "protected", "return", "sealed",
            "super", "then", "this", "throw", "trait", "true", "try", "type", "val", "var",
            "while", "with", "yield",
        ],
        nests_comments: true,
        strings: &[verbatim("\"\"\"", "\"\"\""), string("\""), string("'")],
        has_lifetimes: true,
        ..C_LIKE
    },
    // C and C++
    Language {
        extensions: &["c", "h", "cc", "cpp", "cxx", "hh", "hpp", "hxx"],
        keywords: &[
            "#define", "#elif", "#else", "#endif", "#error", "#if", "#ifdef", "#ifndef",
            "#include", "#pragma", "#undef", "auto", "bool", "break", "case", "catch", "char",
            "class", "const", "const_cast", "constexpr", "continue", "decltype", "default",
            "delete", "do", "double", "dynamic_cast", "else", "enum", "explicit", "extern",
            "false", "final", "float", "for", "friend", "goto", "if", "inline", "int", "long",
            "mutable", "namespace", "new", "noexcept", "nullptr", "operator", "override",
            "private", "protected", "public", "register", "reinterpret_cast", "restrict", "return",
            "short", "signed", "sizeof", "static", "static_assert", "static_cast", "struct",
            "switch", "template", "this", "throw", "true", "try", "typedef", "typename", "union",
            "unsigned", "using", "virtual", "void", "volatile", "while",
        ],
        raw_strings: RawStrings::Cpp,
        has_quotes_in_numbers: true,
        ..C_LIKE
    },
    // C#
    Language {
        extensions: &["cs"],
        keywords: &[
            "#else", "#endif", "#endregion", "#if", "#nullable", "#pragma", "#region", "abstract",
            "as", "async", "await", "base", "bool", "break", "byte", "case", "catch", "char",
            "checked", "class", "const", "continue", "decimal", "default", "delegate", "do",
            "double", "else", "enum", "event", "explicit", "extern", "false", "finally", "fixed",
            "float", "for", "foreach", "get", "goto", "if", "implicit", "in", "int", "interface",
            "internal", "is", "lock", "long", "namespace", "new", "null", "object", "operator",
            "out", "override", "params", "partial", "private", "protected", "public", "readonly",
            "ref", "return", "sbyte", "sealed", "set", "short", "sizeof", "static", "string",
            "struct", "switch", "this", "throw", "true", "try", "typeof", "uint", "ulong",
            "unsafe", "ushort", "using", "var", "virtual", "void", "volatile", "when", "where",
            "while", "yield",
        ],
        strings: &[
            verbatim("\"\"\"", "\"\"\""), verbatim("$@\"", "\""), verbatim("@$\"", "\""),
            verbatim("@\"", "\""), string("\""), string("'"),
        ],
        ..C_LIKE
    },
    // Go
    Language {
        extensions: &["go"],
        keywords: &[
            "bool", "break", "byte", "case", "chan", "const", "continue", "default", "defer",
            "else", "error", "fallthrough", "false", "float32", "float64", "for", "func", "go",
            "goto", "if", "import", "int", "int16", "int32", "int64", "int8", "interface", "iota",
            "map", "nil", "package", "range", "return", "rune", "select", "string", "struct",
            "switch", "true", "type", "uint", "uint16", "uint32", "uint64", "uint8", "uintptr",
            "var",
        ],
        strings: &[verbatim("`", "`"), string("\""), string("'")],
        ..C_LIKE
    },
    // PHP
    Language {
        extensions: &["php", "phtml"],
        keywords: &[
            "FALSE", "NULL", "TRUE", "abstract", "and", "array", "as", "bool", "break", "callable",
            "case", "catch", "class", "clone", "const", "continue", "declare", "default", "do",
            "echo", "else", "elseif", "empty", "endforeach", "endif", "endwhile", "enum",
            "extends", "false", "final", "finally", "float", "fn", "for", "foreach", "function",
            "global", "if", "implements", "include", "include_once", "instanceof", "insteadof",
            "int", "interface", "isset", "iterable", "list", "match", "mixed", "namespace",
            "never", "new", "null", "or", "parent", "print", "private", "protected", "public",
            "readonly", "require", "require_once", "return", "self", "static", "string", "switch",
            "throw", "trait", "true", "try", "unset", "use", "var", "void", "while", "yield",
        ],
        line_comments: &["//", "#"],
        strings: &[multiline("\"", "\""), multiline("'", "'")],
        heredoc: Some((3, true)),
        member_access: "->",
        has_markup: true,
        ..C_LIKE
    },
    // Ruby
    Language {
        extensions: &["rb", "rake"],
        keywords: &[
            "alias", "and", "begin", "break", "case", "class", "def", "do", "else", "elsif", "end",
            "ensure", "false", "for", "if", "in", "module", "next", "nil", "not", "or", "raise",
            "redo", "require", "require_relative", "rescue", "retry", "return", "self", "super",
            "then", "true", "undef", "unless", "until", "when", "while", "yield",
        ],
        line_comments: &["#"],
        block_comment: Some(("=begin", "=end")),
        strings: &[string("\""), string("'"), string("`")],
        has_regexes: true,
        heredoc: Some((2, false)),
        ..C_LIKE
    },
    // Swift
    Language {
        extensions: &["swift"],
        keywords: &[
            "#available", "#else", "#elseif", "#endif", "#if", "Self", "actor", "any", "as",
            "associatedtype", "async", "await", "break", "case", "catch", "class", "continue",
            "convenience", "default", "defer", "deinit", "do", "else", "enum", "extension",
            "fallthrough", "false", "fileprivate", "final", "for", "func", "get", "guard", "if",
            "import", "in", "init", "inout", "internal", "is", "lazy", "let", "mutating", "nil",
            "open", "operator", "override", "private", "protocol", "public", "repeat", "required",
            "rethrows", "return", "self", "set", "some", "static", "struct", "subscript", "super",
            "switch", "throw", "throws", "true", "try", "typealias", "unowned", "var", "weak",
            "where", "while",
        ],
        nests_comments: true,
        strings: &[multiline("\"\"\"", "\"\"\""), string("\"")],
        raw_strings: RawStrings::Swift,
        ..C_LIKE
    },
    // Shell
    Language {
        extensions: &["sh", "bash", "zsh"],
        keywords: &[
            "break", "case", "continue", "declare", "do", "done", "elif", "else", "esac", "eval",
            "exec", "exit", "export", "fi", "for", "function", "if", "in", "local", "readonly",
            "return", "select", "set", "shift", "source", "then", "trap", "unset", "until",
            "while",
        ],
        line_comments: &["#"],
        block_comment: None,
        strings: &[multiline("\"", "\""), multiline("$'", "'"), verbatim("'", "'")],
        heredoc: Some((2, true)),
        member_access: "-",
        has_hash_in_words: true,
        ..C_LIKE
    },
];

#[cfg(test)]
mod tests {
    use super::{Highlighter, TokenKind, LANGUAGES};
    use std::time::{Duration, Instant};

    /// The tokens of a file, written as `kind:text`, with one letter for the kind.
    fn tokens(path: &str, code: &str) -> Vec<String> {
        let mut highlighter = Highlighter::for_path(path).expect("language");
        let mut found = Vec::new();
        for line in code.lines() {
            for token in highlighter.line(line) {
                let kind = match token.kind {
                    TokenKind::Keyword => 'k',
                    TokenKind::String => 's',
                    TokenKind::Comment => 'c',
                    TokenKind::Number => 'n',
                };
                found.push(format!("{kind}:{}", &line[token.range.clone()]));
            }
        }
        found
    }

    #[test]
    fn knows_languages_by_extension() {
        for path in ["a.rs", "src/b.PY", "dir.x/c.tsx", "d.test.kt", r"e\f.cs"] {
            assert!(Highlighter::for_path(path).is_some(), "{path}");
        }
        for path in ["", "Makefile", "a.txt", "a.", "dir.rs/file", "rs"] {
            assert!(Highlighter::for_path(path).is_none(), "{path}");
        }
    }

    #[test]
    fn languages_are_as_the_search_for_tokens_expects() {
        for language in LANGUAGES {
            assert!(language.keywords.is_sorted(), "{:?}", language.extensions);
            for keyword in language.keywords {
                assert!(keyword.is_ascii() && keyword.len() < 32, "{keyword}");
            }
            let opens = language.strings.iter().map(|rule| rule.open);
            let comments = language.line_comments.iter().copied();
            let block_comment = language.block_comment.map(|(open, _)| open);
            for open in opens.chain(comments).chain(block_comment) {
                assert!(!open.starts_with(super::is_word_char), "{open}");
            }
        }
    }

    #[test]
    fn finds_all_kinds() {
        assert_eq!(
            tokens(
                "a.rs",
                "let größe = foo(\"ü\\\"x\", 0xFFu8, 1.5e-3, 0..10); // é"
            ),
            [
                "k:let",
                "s:\"ü\\\"x\"",
                "n:0xFFu8",
                "n:1.5e-3",
                "n:0",
                "n:10",
                "c:// é"
            ]
        );
        // Names that only look like keywords.
        assert_eq!(tokens("a.js", "a.default; iffy; ...this"), ["k:this"]);
        assert_eq!(tokens("a.php", "<?php $class->list(new X)"), ["k:new"]);
        assert_eq!(tokens("a.sh", "a --if; if b"), ["k:if"]);
    }

    #[test]
    fn follows_block_comments_over_lines() {
        assert_eq!(
            tokens("a.rs", "/* a /* b */\nif */ if"),
            ["c:/* a /* b */", "c:if */", "k:if"]
        );
        assert_eq!(
            tokens("a.java", "/* a /* b */ if\n/*/ x */ if"),
            ["c:/* a /* b */", "k:if", "c:/*/ x */", "k:if"]
        );
        assert_eq!(
            tokens("a.rb", "x =begin\n=begin\nif\n=end\nif"),
            ["k:begin", "c:=begin", "c:if", "c:=end", "k:if"]
        );
    }

    #[test]
    fn follows_strings_over_lines() {
        assert_eq!(
            tokens("a.py", "x = '''a\n\nif'b''' if"),
            ["s:'''a", "s:if'b'''", "k:if"]
        );
        assert_eq!(
            tokens("a.ts", "`a ${b}\nif` if"),
            ["s:`a ${b}", "s:if`", "k:if"]
        );
        assert_eq!(tokens("a.go", "`\\` if"), ["s:`\\`", "k:if"]);
        assert_eq!(
            tokens("a.kt", "\"\"\"a\"\"\"\" if"),
            ["s:\"\"\"a\"\"\"\"", "k:if"]
        );
        assert_eq!(tokens("a.cs", "@\"\\\" if"), ["s:@\"\\\"", "k:if"]);
        assert_eq!(
            tokens("a.cs", "@\"a\"\"\nif\"\"\"; if"),
            ["s:@\"a\"\"", "s:if\"\"\"", "k:if"]
        );
        // A string without an end stops at the end of the line, unless a backslash is there.
        assert_eq!(tokens("a.c", "\"a\nif"), ["s:\"a", "k:if"]);
        assert_eq!(
            tokens("a.c", "\"a\\\nif\"\nif"),
            ["s:\"a\\", "s:if\"", "k:if"]
        );
        assert_eq!(tokens("a.c", "\"a\\\n\nif"), ["s:\"a\\", "k:if"]);
    }

    #[test]
    fn reads_raw_strings() {
        assert_eq!(
            tokens("a.rs", "br##\"a\"#\nif\"## if r#type"),
            ["s:br##\"a\"#", "s:if\"##", "k:if"]
        );
        assert_eq!(tokens("a.swift", "#\"a\"b\"# if"), ["s:#\"a\"b\"#", "k:if"]);
        assert_eq!(
            tokens("a.cpp", "R\"x(a)\"\n)x\" if"),
            ["s:R\"x(a)\"", "s:)x\"", "k:if"]
        );
    }

    #[test]
    fn tells_characters_from_lifetimes() {
        assert_eq!(
            tokens("a.rs", r"&'static str, 'a', '\'', 'ü', b'\\', <'a>"),
            ["k:str", "s:'a'", r"s:'\''", "s:'ü'", r"s:'\\'"]
        );
        assert_eq!(tokens("a.cpp", "1'000'000 'a'"), ["n:1'000'000", "s:'a'"]);
    }

    #[test]
    fn tells_regexes_from_divisions() {
        assert_eq!(
            tokens("a.js", r#"a / b / c; x = /["/]\/'/gi; return /`/"#),
            [r#"s:/["/]\/'/gi"#, "k:return", "s:/`/"]
        );
        assert_eq!(tokens("a.jsx", "<b>x</b><i>y</i>"), [""; 0]);
    }

    #[test]
    fn reads_heredocs() {
        assert_eq!(
            tokens(
                "a.sh",
                "cat <<-'EOF' | if\ndon't\n\tEOF\nif <<<A\nif $((1 << n))\nif"
            ),
            ["s:'EOF'", "k:if", "s:don't", "s:\tEOF", "k:if", "k:if", "n:1", "k:if"]
        );
        assert_eq!(
            tokens("a.php", "<?php f(<<<SQL\n  if SQLX\n  SQL, 1);"),
            ["s:  if SQLX", "s:  SQL", "n:1"]
        );
        assert_eq!(
            tokens("a.rb", "a << B\nif <<~SQL\nif\nSQL\nif"),
            ["k:if", "s:if", "s:SQL", "k:if"]
        );
    }

    #[test]
    fn tells_hash_comments_from_other_hashes() {
        assert_eq!(tokens("a.sh", "if $# ${a#b} a#b # c"), ["k:if", "c:# c"]);
        assert_eq!(tokens("a.sh", r"\' if"), ["k:if"]);
        assert_eq!(tokens("a.php", "<?php #[A] if # c"), ["k:if", "c:# c"]);
        assert_eq!(tokens("a.c", "#include <a>"), ["k:#include"]);
    }

    #[test]
    fn colors_only_the_code_in_php_files() {
        assert_eq!(
            tokens("a.php", "don't if <?php if // a ?> isn't\n<?= if ?> if"),
            ["k:if", "c:// a ", "k:if"]
        );
    }

    /// Random lines of the pieces that the lexer looks for, and some that it does not.
    #[test]
    fn returns_ordered_tokens_for_any_text() {
        const PIECES: &[&str] = &[
            "\"", "'", "`", "\\", "/", "*", "/*", "*/", "//", "#", "[", "]", "(", ")", "r", "b",
            "R\"", "$", "@", "<", "<<", "<<<", "<?", "?>", "EOF", "-", "~", "=begin", "=end", " ",
            "\t", "0x", "1", ".", "e", "+", "_", "if", "ü", "日", "🦀", "\u{301}", "\u{a0}", "\0",
        ];
        let mut seed = 1u64;
        let mut random = |limit: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 32) as usize % limit
        };
        for language in LANGUAGES {
            for _ in 0..2_000 {
                let path = format!("a.{}", language.extensions[0]);
                let mut highlighter = Highlighter::for_path(&path).expect("language");
                for _ in 0..4 {
                    let line: String = (0..random(12))
                        .map(|_| PIECES[random(PIECES.len())])
                        .collect();
                    let mut end = 0;
                    for token in highlighter.line(&line) {
                        assert!(end <= token.range.start, "{path} {line:?}");
                        assert!(token.range.start < token.range.end, "{path} {line:?}");
                        // Fails if the range splits a character.
                        assert!(line.get(token.range.clone()).is_some(), "{path} {line:?}");
                        end = token.range.end;
                    }
                }
            }
        }
    }

    /// Skipped lines must leave the same state as lines that were read.
    #[test]
    fn skips_lines_without_changing_the_tokens_of_later_ones() {
        const PIECES: &[&str] = &[
            "\"", "'", "`", "/*", "*/", "//", "#", "r#", "R\"(", "<<EOF", "<<<EOF", "EOF", "<?",
            "?>", "=begin", "=end", "\\", " ", "a", "if", "1", "(", ")", ".", ",", "=", "+", "$",
        ];
        let mut seed = 1u64;
        let mut random = |limit: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 32) as usize % limit
        };
        for language in LANGUAGES {
            let path = format!("a.{}", language.extensions[0]);
            for _ in 0..2_000 {
                let mut reading = Highlighter::for_path(&path).expect("language");
                let mut skipping = Highlighter::for_path(&path).expect("language");
                for _ in 0..6 {
                    let mut line = String::new();
                    for _ in 0..random(8) {
                        // Mostly the last pieces, which open nothing, so that lines are skipped.
                        line += match random(4) {
                            0 => PIECES[random(PIECES.len())],
                            _ => PIECES[PIECES.len() - 1 - random(11)],
                        };
                    }
                    let tokens = reading.line(&line);
                    if random(2) == 0 {
                        skipping.skip_line(&line);
                    } else {
                        assert_eq!(skipping.line(&line), tokens, "{path} {line:?}");
                    }
                }
            }
        }
    }

    /// Reading a line again for each of its bytes would take too long here.
    #[test]
    fn needs_little_time_for_long_lines() {
        for piece in [
            "\"", "'", "`", "\\", "/", "=/[", "/*", "#", "r#", "R\"", "<", "<< ", "<<-", "$", "a",
            "a ", "1", "1.", "'\\", "\"\\", "<?", "?>", "<?#", "=", "-", "ü", "\"\"\"", " ",
        ] {
            let line = piece.repeat(30_000 / piece.len());
            for language in LANGUAGES {
                let path = format!("a.{}", language.extensions[0]);
                let mut highlighter = Highlighter::for_path(&path).expect("language");
                highlighter.line("<?php");
                let start = Instant::now();
                highlighter.line(&line);
                highlighter.line(&line);
                let time = start.elapsed();
                assert!(time < Duration::from_secs(1), "{path} {piece:?} {time:?}");
            }
        }
    }
}
