//! A small Rust lexer for the text gates (`purity`, `unsafe`).
//!
//! It turns a source file into identifiers, string literals, path separators (`::`) and single
//! punctuation characters, and sets comments aside with their line numbers. That is enough to
//! find `unsafe`, `extern "C" fn`, `RcBlock::new(` or a `std::fs` path without being fooled by
//! the same words in a comment or a string, which a plain `grep` would be.
//!
//! Limits (this is a tokenizer, not a parser):
//! - A char literal is told from a lifetime by its shape (`'x'`, `'\n'` against `'a`).
//! - Numbers are one token; their suffixes and exponents are not interpreted.
//! - Macro bodies are plain tokens, so a macro that builds `unsafe` or a path from fragments is
//!   not seen. Invalid or unterminated input never loops; it ends the token stream early.

/// One token. `::` is its own token so that paths are easy to follow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tok {
    /// An identifier or keyword (`unsafe`, `fn`, `std`); a raw identifier `r#x` reads as `x`.
    Ident(String),
    /// A string literal (plain, raw or byte), without its quotes and escapes unprocessed.
    Str(String),
    /// A char literal, a lifetime or a number.
    Other,
    /// Any other single character (`{`, `,`, `|`, `-`, `>`, `:` that is not part of `::`).
    Punct(char),
    /// `::`
    PathSep,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub tok: Tok,
    /// 1-based line where the token starts.
    pub line: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommentKind {
    /// `// text` (also `//// text`)
    Line,
    /// `/// text` or `//! text`
    Doc,
    /// `/* text */`
    Block,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comment {
    /// 1-based line where the comment starts.
    pub line: usize,
    /// The text after the comment marker (`//`, `/*`), up to the end of the line or the comment.
    pub text: String,
    pub kind: CommentKind,
}

#[derive(Debug, Default)]
pub struct Lexed {
    pub tokens: Vec<Token>,
    pub comments: Vec<Comment>,
}

struct Lexer {
    cs: Vec<char>,
    i: usize,
    line: usize,
    out: Lexed,
}

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Lex `src`. Never fails: input rustc would reject just ends the stream early.
pub fn lex(src: &str) -> Lexed {
    let mut lx = Lexer {
        cs: src.chars().collect(),
        i: 0,
        line: 1,
        out: Lexed::default(),
    };
    lx.run();
    lx.out
}

impl Lexer {
    fn at(&self, n: usize) -> Option<char> {
        self.cs.get(self.i + n).copied()
    }

    /// Consume one char, counting lines.
    fn bump(&mut self) -> Option<char> {
        let c = self.at(0)?;
        self.i += 1;
        if c == '\n' {
            self.line += 1;
        }
        Some(c)
    }

    fn push(&mut self, tok: Tok, line: usize) {
        self.out.tokens.push(Token { tok, line });
    }

    fn run(&mut self) {
        while let Some(c) = self.at(0) {
            let line = self.line;
            match c {
                c if c.is_whitespace() => {
                    self.bump();
                }
                '/' if self.at(1) == Some('/') => self.line_comment(),
                '/' if self.at(1) == Some('*') => self.block_comment(),
                '"' => {
                    let s = self.quoted();
                    self.push(Tok::Str(s), line);
                }
                '\'' => {
                    self.tick();
                    self.push(Tok::Other, line);
                }
                c if c.is_ascii_digit() => {
                    while self.at(0).is_some_and(is_ident_char) {
                        self.bump();
                    }
                    self.push(Tok::Other, line);
                }
                c if is_ident_start(c) => self.word(),
                ':' if self.at(1) == Some(':') => {
                    self.bump();
                    self.bump();
                    self.push(Tok::PathSep, line);
                }
                c => {
                    self.bump();
                    self.push(Tok::Punct(c), line);
                }
            }
        }
    }

    fn line_comment(&mut self) {
        let line = self.line;
        self.bump();
        self.bump();
        let mut text = String::new();
        while let Some(c) = self.at(0) {
            if c == '\n' {
                break;
            }
            text.push(c);
            self.bump();
        }
        let doc = (text.starts_with('/') && !text.starts_with("//")) || text.starts_with('!');
        let kind = if doc {
            CommentKind::Doc
        } else {
            CommentKind::Line
        };
        self.out.comments.push(Comment { line, text, kind });
    }

    /// `/* ... */`, which nests in Rust.
    fn block_comment(&mut self) {
        let line = self.line;
        self.bump();
        self.bump();
        let mut depth = 1_usize;
        let mut text = String::new();
        while depth > 0 {
            match (self.at(0), self.at(1)) {
                (Some('/'), Some('*')) => {
                    depth += 1;
                    text.push_str("/*");
                    self.bump();
                    self.bump();
                }
                (Some('*'), Some('/')) => {
                    depth -= 1;
                    if depth > 0 {
                        text.push_str("*/");
                    }
                    self.bump();
                    self.bump();
                }
                (Some(_), _) => {
                    if let Some(c) = self.bump() {
                        text.push(c);
                    }
                }
                (None, _) => break,
            }
        }
        self.out.comments.push(Comment {
            line,
            text,
            kind: CommentKind::Block,
        });
    }

    /// A `"..."` literal; the cursor is on the opening quote. Escapes stay as written.
    fn quoted(&mut self) -> String {
        self.bump();
        let mut s = String::new();
        while let Some(c) = self.bump() {
            match c {
                '"' => break,
                '\\' => {
                    s.push('\\');
                    if let Some(n) = self.bump() {
                        s.push(n);
                    }
                }
                c => s.push(c),
            }
        }
        s
    }

    /// The body of a raw string; the cursor is on the opening quote, `hashes` is the number of
    /// `#` that closes it.
    fn raw(&mut self, hashes: usize) -> String {
        self.bump();
        let mut s = String::new();
        while let Some(c) = self.bump() {
            if c == '"' && (0..hashes).all(|k| self.at(k) == Some('#')) {
                self.i += hashes;
                break;
            }
            s.push(c);
        }
        s
    }

    /// `(prefix length, hashes)` when a raw string (`r"`, `r#"`, `br"`, `cr#"`) starts here.
    fn raw_start(&self) -> Option<(usize, usize)> {
        let mut k = 0;
        if matches!(self.at(0), Some('b' | 'c')) {
            k = 1;
        }
        if self.at(k) != Some('r') {
            return None;
        }
        k += 1;
        let mut hashes = 0;
        while self.at(k + hashes) == Some('#') {
            hashes += 1;
        }
        (self.at(k + hashes) == Some('"')).then_some((k, hashes))
    }

    /// A char literal or a lifetime; the cursor is on the `'`.
    fn tick(&mut self) {
        match (self.at(1), self.at(2)) {
            (Some('\\'), _) => {
                // '\n', '\'', '\x41', '\u{1F600}': skip to the closing quote (bounded)
                self.bump();
                self.bump();
                self.bump();
                for _ in 0..10 {
                    if self.bump() == Some('\'') {
                        break;
                    }
                }
            }
            (Some(_), Some('\'')) => {
                self.bump();
                self.bump();
                self.bump();
            }
            (Some(c), _) if is_ident_start(c) => {
                self.bump();
                while self.at(0).is_some_and(is_ident_char) {
                    self.bump();
                }
            }
            _ => {
                self.bump();
            }
        }
    }

    /// An identifier, or a string / char literal with a `b`, `c` or `r` prefix.
    fn word(&mut self) {
        let line = self.line;
        if let Some((prefix, hashes)) = self.raw_start() {
            self.i += prefix + hashes;
            let s = self.raw(hashes);
            self.push(Tok::Str(s), line);
            return;
        }
        match (self.at(0), self.at(1), self.at(2)) {
            (Some('b' | 'c'), Some('"'), _) => {
                self.bump();
                let s = self.quoted();
                self.push(Tok::Str(s), line);
                return;
            }
            (Some('b'), Some('\''), _) => {
                self.bump();
                self.tick();
                self.push(Tok::Other, line);
                return;
            }
            (Some('r'), Some('#'), Some(c)) if is_ident_start(c) => {
                self.bump();
                self.bump();
            }
            _ => {}
        }
        let mut word = String::new();
        while let Some(c) = self.at(0).filter(|c| is_ident_char(*c)) {
            word.push(c);
            self.bump();
        }
        self.push(Tok::Ident(word), line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(src: &str) -> Vec<Tok> {
        lex(src).tokens.into_iter().map(|t| t.tok).collect()
    }

    fn id(s: &str) -> Tok {
        Tok::Ident(s.into())
    }

    fn idents(src: &str) -> Vec<String> {
        toks(src)
            .into_iter()
            .filter_map(|t| match t {
                Tok::Ident(s) => Some(s),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn paths_and_punctuation() {
        assert_eq!(
            toks("use std::{fs, time::Instant};"),
            [
                id("use"),
                id("std"),
                Tok::PathSep,
                Tok::Punct('{'),
                id("fs"),
                Tok::Punct(','),
                id("time"),
                Tok::PathSep,
                id("Instant"),
                Tok::Punct('}'),
                Tok::Punct(';'),
            ]
        );
        // a lone colon is not a path separator
        assert_eq!(toks("a: B"), [id("a"), Tok::Punct(':'), id("B")]);
    }

    #[test]
    fn comments_are_not_tokens() {
        let l = lex("// unsafe {\n/* unsafe /* nested */ still */ x // tail\n");
        assert_eq!(
            l.tokens.iter().map(|t| &t.tok).collect::<Vec<_>>(),
            [&id("x")]
        );
        assert_eq!(l.tokens[0].line, 2);
        assert_eq!(l.comments.len(), 3);
        assert_eq!(l.comments[0].kind, CommentKind::Line);
        assert_eq!(l.comments[0].line, 1);
        assert_eq!(l.comments[0].text, " unsafe {");
        assert_eq!(l.comments[1].kind, CommentKind::Block);
        assert_eq!(l.comments[2].text, " tail");
    }

    #[test]
    fn doc_comments_are_marked() {
        let l = lex("/// outer\n//! inner\n//// four slashes\n// plain\n");
        let kinds: Vec<_> = l.comments.iter().map(|c| c.kind).collect();
        assert_eq!(
            kinds,
            [
                CommentKind::Doc,
                CommentKind::Doc,
                CommentKind::Line,
                CommentKind::Line
            ]
        );
    }

    #[test]
    fn strings_are_one_token() {
        assert_eq!(
            toks(r#"f("unsafe { \" std::fs", 'c')"#),
            [
                id("f"),
                Tok::Punct('('),
                Tok::Str("unsafe { \\\" std::fs".into()),
                Tok::Punct(','),
                Tok::Other,
                Tok::Punct(')'),
            ]
        );
        assert_eq!(
            toks(r####"r#"unsafe " still"# x"####),
            [Tok::Str("unsafe \" still".into()), id("x")]
        );
        assert_eq!(
            toks(r#"br"raw" b"bytes""#),
            [Tok::Str("raw".into()), Tok::Str("bytes".into())]
        );
        assert_eq!(
            toks(r#"extern "C" fn"#),
            [id("extern"), Tok::Str("C".into()), id("fn")]
        );
    }

    #[test]
    fn raw_identifiers_are_identifiers() {
        assert_eq!(toks("r#type r#unsafe"), [id("type"), id("unsafe")]);
    }

    #[test]
    fn char_literals_and_lifetimes() {
        let src = "fn f<'a>(x: &'a str) -> char { '\\'' } 'x' '\\n' '\\u{1F600}' 'é'";
        assert_eq!(
            idents(src),
            ["fn", "f", "x", "str", "char"],
            "no stray `a`, `static` or `n` identifiers"
        );
        assert_eq!(idents("&'static str"), ["str"]);
        assert_eq!(idents("'label: loop {}"), ["loop"]);
    }

    #[test]
    fn numbers_are_not_identifiers() {
        assert_eq!(idents("let x = 0x1F + 1_000u32 + 1e3;"), ["let", "x"]);
    }

    #[test]
    fn line_numbers_follow_multiline_literals_and_comments() {
        let l = lex("a\n\"x\ny\"\n/* c\nd */ b\nr#\"p\nq\"# c\n");
        let lines: Vec<(Tok, usize)> = l.tokens.into_iter().map(|t| (t.tok, t.line)).collect();
        assert_eq!(
            lines,
            [
                (id("a"), 1),
                (Tok::Str("x\ny".into()), 2),
                (id("b"), 5),
                (Tok::Str("p\nq".into()), 6),
                (id("c"), 7),
            ]
        );
        assert_eq!(l.comments[0].line, 4);
    }

    #[test]
    fn an_unterminated_literal_does_not_loop() {
        // rustc rejects these files long before the gates see them; the lexer must still end
        let _ = lex("\"never closed");
        let _ = lex("/* never closed");
        let _ = lex("r#\"never closed");
        let _ = lex("'");
    }
}
