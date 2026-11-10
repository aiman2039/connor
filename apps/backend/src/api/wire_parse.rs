//! `export type Name = …;` declarations to [`WireType`]: the TypeScript that `ts-rs`
//! writes (objects, unions, intersections, string literals, `Array<T>`, `Record<K, V>`,
//! `{ [key in string]?: T }`, tuples). Anything else is kept as text ([`WireType::Other`]).

use super::wire::{WireObject, WireType};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Token {
    Ident(String),
    Str(String),
    Num(String),
    Punct(char),
}

pub(crate) struct WireParser {
    tokens: Vec<Token>,
    at: usize,
}

impl WireParser {
    /// Every exported type alias of `text`, in source order.
    pub(crate) fn declarations(text: &str) -> Vec<(String, WireType)> {
        let mut parser = Self {
            tokens: Self::tokens(text),
            at: 0,
        };
        let mut out = Vec::new();
        while parser.at < parser.tokens.len() {
            if parser.peek_ident("export")
                && parser.ident_at(parser.at + 1) == Some("type")
                && let Some(Token::Ident(name)) = parser.tokens.get(parser.at + 2).cloned()
            {
                {
                    parser.at += 3;
                    if parser.eat('<') {
                        parser.skip_to_close('<', '>');
                    }
                    if parser.eat('=') {
                        let start = parser.at;
                        let schema = parser.union().filter(|_| parser.peek_punct(';'));
                        let schema = schema.unwrap_or_else(|| {
                            parser.at = start;
                            WireType::Other(parser.text_to_semicolon())
                        });
                        out.push((name, schema));
                    }
                    continue;
                }
            }
            parser.at += 1;
        }
        out
    }

    fn union(&mut self) -> Option<WireType> {
        self.eat('|');
        let mut members = vec![self.intersection()?];
        while self.eat('|') {
            members.push(self.intersection()?);
        }
        Some(if members.len() == 1 {
            members.remove(0)
        } else {
            let mut flat = Vec::new();
            for member in members {
                match member {
                    WireType::AnyOf(inner) => flat.extend(inner),
                    other => flat.push(other),
                }
            }
            WireType::AnyOf(flat)
        })
    }

    fn intersection(&mut self) -> Option<WireType> {
        let mut parts = vec![self.postfix()?];
        while self.eat('&') {
            parts.push(self.postfix()?);
        }
        Some(if parts.len() == 1 {
            parts.remove(0)
        } else {
            WireType::AllOf(parts)
        })
    }

    fn postfix(&mut self) -> Option<WireType> {
        let mut ty = self.primary()?;
        while self.peek_punct('[') && self.tokens.get(self.at + 1) == Some(&Token::Punct(']')) {
            self.at += 2;
            ty = WireType::Array(Box::new(ty));
        }
        Some(ty)
    }

    fn primary(&mut self) -> Option<WireType> {
        let token = self.tokens.get(self.at)?.clone();
        self.at += 1;
        match token {
            Token::Str(text) => Some(WireType::Const(text)),
            Token::Num(text) => Some(WireType::Other(text)),
            Token::Punct('{') => self.object(),
            Token::Punct('[') => {
                let mut items = Vec::new();
                while !self.eat(']') {
                    items.push(self.union()?);
                    if !self.eat(',') && !self.peek_punct(']') {
                        return None;
                    }
                }
                Some(WireType::Tuple(items))
            }
            Token::Punct('(') => {
                let inner = self.union()?;
                self.eat(')').then_some(inner)
            }
            Token::Ident(name) => self.named(name),
            Token::Punct(_) => None,
        }
    }

    fn named(&mut self, name: String) -> Option<WireType> {
        match name.as_str() {
            "string" | "number" | "boolean" => return Some(WireType::Prim(name)),
            "bigint" => return Some(WireType::Prim("number".into())),
            "null" => return Some(WireType::Null),
            "unknown" | "any" => return Some(WireType::Any),
            _ => {}
        }
        if !self.eat('<') {
            return Some(WireType::Ref(name));
        }
        let mut args = vec![self.union()?];
        while self.eat(',') {
            args.push(self.union()?);
        }
        if !self.eat('>') {
            return None;
        }
        match (name.as_str(), args.len()) {
            ("Array", 1) => Some(WireType::Array(Box::new(args.remove(0)))),
            ("Record", 2) => Some(WireType::Map(Box::new(args.remove(1)))),
            _ => Some(WireType::Other(format!(
                "{name}<{}>",
                args.iter()
                    .map(|a| a.to_json().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
        }
    }

    /// After `{`: fields up to `}`. An object with only an index signature is a map.
    fn object(&mut self) -> Option<WireType> {
        let mut object = WireObject::default();
        let mut index = None;
        while !self.eat('}') {
            if self.peek_ident("readonly") && !self.next_is_key_end() {
                self.at += 1;
            }
            if self.eat('[') {
                // `[key in string]` or `[key: string]`.
                self.skip_to_close('[', ']');
                self.eat('?');
                if !self.eat(':') {
                    return None;
                }
                index = Some(self.union()?);
            } else {
                let key = match self.tokens.get(self.at)?.clone() {
                    Token::Ident(key) | Token::Str(key) => key,
                    _ => return None,
                };
                self.at += 1;
                let optional = self.eat('?');
                if !self.eat(':') {
                    return None;
                }
                let ty = self.union()?;
                if !optional {
                    object.required.insert(key.clone());
                }
                object.properties.insert(key, ty);
            }
            if !self.eat(',') && !self.eat(';') && !self.peek_punct('}') {
                return None;
            }
        }
        Some(match index {
            Some(value) if object.properties.is_empty() => WireType::Map(Box::new(value)),
            _ => WireType::Object(object),
        })
    }

    /// After an opening `open`: skips to the matching `close`.
    fn skip_to_close(&mut self, open: char, close: char) {
        let mut depth = 1;
        while let Some(token) = self.tokens.get(self.at) {
            self.at += 1;
            if *token == Token::Punct(open) {
                depth += 1;
            } else if *token == Token::Punct(close) {
                depth -= 1;
                if depth == 0 {
                    return;
                }
            }
        }
    }

    /// The tokens up to the next `;` (consumed), joined by spaces.
    fn text_to_semicolon(&mut self) -> String {
        let mut words = Vec::new();
        while let Some(token) = self.tokens.get(self.at) {
            self.at += 1;
            match token {
                Token::Punct(';') => break,
                Token::Ident(t) | Token::Num(t) => words.push(t.clone()),
                Token::Str(t) => words.push(format!("{t:?}")),
                Token::Punct(c) => words.push(c.to_string()),
            }
        }
        words.join(" ")
    }

    fn next_is_key_end(&self) -> bool {
        matches!(self.tokens.get(self.at + 1), Some(Token::Punct(':' | '?')))
    }

    fn eat(&mut self, c: char) -> bool {
        let hit = self.peek_punct(c);
        if hit {
            self.at += 1;
        }
        hit
    }

    fn peek_punct(&self, c: char) -> bool {
        self.tokens.get(self.at) == Some(&Token::Punct(c))
    }

    fn peek_ident(&self, word: &str) -> bool {
        self.ident_at(self.at) == Some(word)
    }

    fn ident_at(&self, at: usize) -> Option<&str> {
        match self.tokens.get(at) {
            Some(Token::Ident(word)) => Some(word),
            _ => None,
        }
    }

    /// Identifiers, string and number literals and punctuation; comments dropped.
    fn tokens(text: &str) -> Vec<Token> {
        let chars: Vec<char> = text.chars().collect();
        let mut out = Vec::new();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if c.is_whitespace() {
                i += 1;
            } else if c == '/' && chars.get(i + 1) == Some(&'/') {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            } else if c == '/' && chars.get(i + 1) == Some(&'*') {
                i += 2;
                while i < chars.len() && !(chars[i] == '*' && chars.get(i + 1) == Some(&'/')) {
                    i += 1;
                }
                i += 2;
            } else if c == '"' || c == '\'' {
                let mut value = String::new();
                i += 1;
                while i < chars.len() && chars[i] != c {
                    if chars[i] == '\\' {
                        i += 1;
                    }
                    if let Some(ch) = chars.get(i) {
                        value.push(*ch);
                    }
                    i += 1;
                }
                i += 1;
                out.push(Token::Str(value));
            } else if c.is_alphabetic() || c == '_' || c == '$' {
                let start = i;
                while i < chars.len()
                    && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '$')
                {
                    i += 1;
                }
                out.push(Token::Ident(chars[start..i].iter().collect()));
            } else if c.is_ascii_digit()
                || (c == '-' && chars.get(i + 1).is_some_and(char::is_ascii_digit))
            {
                let start = i;
                i += 1;
                while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '.') {
                    i += 1;
                }
                out.push(Token::Num(chars[start..i].iter().collect()));
            } else {
                out.push(Token::Punct(c));
                i += 1;
            }
        }
        out
    }
}

/// Parsed declarations by name (the first one wins).
#[cfg(test)]
pub(crate) fn parse_map(text: &str) -> std::collections::BTreeMap<String, WireType> {
    let mut out = std::collections::BTreeMap::new();
    for (name, schema) in WireParser::declarations(text) {
        out.entry(name).or_insert(schema);
    }
    out
}
