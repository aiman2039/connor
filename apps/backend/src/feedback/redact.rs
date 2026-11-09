//! Removes secret-looking values from a command's argv before it reaches the feedback log.
//!
//! Best effort: this finds values by name and shape, so it can miss a secret in a form it
//! does not know (`mysql -phunter2`). It prefers to hide too much: the log only needs the
//! shape of a command.

const MASK: &str = "[redacted]";
/// A name that holds one of these (any case) names a secret.
const SECRET_NAME_WORDS: &[&str] = &[
    "token",
    "secret",
    "passw",
    "credential",
    "apikey",
    "authorization",
    "cookie",
    "privatekey",
];
/// A name with one of these as a whole `-`, `_` or `.` separated part names a secret.
const SECRET_NAME_PARTS: &[&str] = &["key", "auth", "pass", "pwd", "pat"];
/// The word after one of these is a credential.
const AUTH_SCHEMES: &[&str] = &["bearer", "basic"];
/// These flags take `user:password`; without the `:` the value is not a secret.
const USER_FLAGS: &[&str] = &["-u", "--user", "--proxy-user"];
/// Fixed starts of well-known token formats.
const TOKEN_PREFIXES: &[&str] = &[
    "sk-",
    "sk_",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "xoxa-",
    "xoxb-",
    "xoxp-",
    "xoxs-",
    "AKIA",
    "ASIA",
    "AIza",
    "eyJ",
    "hf_",
    "npm_",
];
/// A word shorter than this is not a token, even with a known start (`sk-learn`).
const MIN_TOKEN_LEN: usize = 20;

pub(super) struct ArgvRedactor;

impl ArgvRedactor {
    /// `argv` with each secret-looking value replaced by a mask.
    pub(super) fn redact(argv: &[String]) -> Vec<String> {
        let mut previous = "";
        argv.iter()
            .map(|arg| {
                let hide = Self::follows_secret_flag(previous, arg);
                previous = arg;
                if hide {
                    MASK.to_string()
                } else {
                    Self::redact_text(arg)
                }
            })
            .collect()
    }

    /// One argument, which can also be a whole shell command (`bash -c "..."`).
    fn redact_text(text: &str) -> String {
        let text = Self::redact_url_credentials(text);
        let text = Self::redact_words_after_flags(&text);
        let text = Self::redact_named_values(&text);
        Self::redact_known_tokens(&text)
    }

    /// `true` when `value` is the secret that `previous` introduces.
    fn follows_secret_flag(previous: &str, value: &str) -> bool {
        let flag = previous.trim_start_matches(['\'', '"']);
        if AUTH_SCHEMES.iter().any(|s| flag.eq_ignore_ascii_case(s)) {
            return true;
        }
        if USER_FLAGS.contains(&flag) {
            return value.contains(':');
        }
        flag.starts_with('-')
            && !flag.contains('=')
            && Self::is_secret_name(flag.trim_start_matches('-'))
    }

    fn is_secret_name(name: &str) -> bool {
        let lower = name.to_ascii_lowercase();
        lower != "pwd"
            && (SECRET_NAME_WORDS.iter().any(|w| lower.contains(w))
                || lower
                    .split(['-', '_', '.'])
                    .any(|part| SECRET_NAME_PARTS.contains(&part)))
    }

    /// `scheme://user:password@host` keeps its scheme and host.
    fn redact_url_credentials(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(scheme_end) = rest.find("://") {
            let authority_start = scheme_end + "://".len();
            out.push_str(&rest[..authority_start]);
            let after = &rest[authority_start..];
            let authority_len = after
                .find(|c: char| c.is_whitespace() || "/?#'\"".contains(c))
                .unwrap_or(after.len());
            rest = match after[..authority_len].rfind('@') {
                Some(at) if at > 0 => {
                    out.push_str(MASK);
                    &after[at..]
                }
                _ => after,
            };
        }
        out.push_str(rest);
        out
    }

    /// `--token abc` and `Bearer abc` inside one argument.
    fn redact_words_after_flags(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut previous = "";
        for piece in text.split_inclusive(char::is_whitespace) {
            let word = piece.trim_end();
            if !word.is_empty() && Self::follows_secret_flag(previous, word) {
                out.push_str(MASK);
                // A closing quote stays: the header scan after this pass stops at it.
                out.push_str(&word[word.trim_end_matches(['\'', '"']).len()..]);
            } else {
                out.push_str(word);
            }
            out.push_str(&piece[word.len()..]);
            if !word.is_empty() {
                previous = word;
            }
        }
        out
    }

    /// `FOO_KEY=abc`, `X-Api-Key: abc`, `"token":"abc"`, `?token=abc`.
    fn redact_named_values(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let (mut copied, mut pos) = (0, 0);
        while pos < text.len() {
            match Self::secret_value_span(text, pos) {
                Some((start, end)) => {
                    out.push_str(&text[copied..start]);
                    out.push_str(MASK);
                    copied = end;
                    pos = end;
                }
                None => pos += 1,
            }
        }
        out.push_str(&text[copied..]);
        out
    }

    /// The byte range of a secret value, when `pos` holds the `=` or `:` after a secret name.
    fn secret_value_span(text: &str, pos: usize) -> Option<(usize, usize)> {
        let bytes = text.as_bytes();
        let separator = bytes[pos];
        if separator != b'=' && separator != b':' {
            return None;
        }
        let name_end = pos - usize::from(pos > 0 && Self::is_quote(bytes[pos - 1]));
        let name_start = bytes[..name_end]
            .iter()
            .rposition(|byte| !Self::is_name_byte(*byte))
            .map_or(0, |index| index + 1);
        if !Self::is_secret_name(&text[name_start..name_end]) {
            return None;
        }
        let start = Self::value_start(bytes, pos + 1, separator);
        let end = Self::value_end(bytes, start, separator);
        (end > start).then_some((start, end))
    }

    fn value_start(bytes: &[u8], from: usize, separator: u8) -> usize {
        if separator != b':' {
            return from;
        }
        let spaces = bytes[from..]
            .iter()
            .take_while(|byte| matches!(byte, b' ' | b'\t'))
            .count();
        from + spaces
    }

    /// The end of a value: its closing quote, or its first delimiter. A `:` value is a
    /// header value, which can hold spaces.
    fn value_end(bytes: &[u8], start: usize, separator: u8) -> usize {
        let Some(first) = bytes.get(start) else {
            return start;
        };
        if Self::is_quote(*first) {
            return bytes[start + 1..]
                .iter()
                .position(|byte| byte == first)
                .map_or(bytes.len(), |index| start + index + 2);
        }
        let is_end = |byte: u8| {
            Self::is_quote(byte)
                || if separator == b':' {
                    matches!(byte, b'\r' | b'\n')
                } else {
                    byte.is_ascii_whitespace() || matches!(byte, b'&' | b';')
                }
        };
        bytes[start..]
            .iter()
            .position(|byte| is_end(*byte))
            .map_or(bytes.len(), |index| start + index)
    }

    fn redact_known_tokens(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(start) = rest.find(Self::is_token_char) {
            out.push_str(&rest[..start]);
            let run = &rest[start..];
            let end = run
                .find(|c: char| !Self::is_token_char(c))
                .unwrap_or(run.len());
            let word = &run[..end];
            out.push_str(if Self::looks_like_token(word) {
                MASK
            } else {
                word
            });
            rest = &run[end..];
        }
        out.push_str(rest);
        out
    }

    fn looks_like_token(word: &str) -> bool {
        word.len() >= MIN_TOKEN_LEN && TOKEN_PREFIXES.iter().any(|p| word.starts_with(p))
    }

    fn is_token_char(c: char) -> bool {
        c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')
    }

    fn is_name_byte(byte: u8) -> bool {
        byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
    }

    fn is_quote(byte: u8) -> bool {
        matches!(byte, b'\'' | b'"')
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn redact(argv: &[&str]) -> Vec<String> {
        let argv: Vec<String> = argv.iter().map(ToString::to_string).collect();
        ArgvRedactor::redact(&argv)
    }

    #[test]
    fn authorization_headers_are_hidden() {
        let out = redact(&[
            "curl",
            "-H",
            "Authorization: Bearer abc123",
            "https://x.dev",
        ]);
        assert_eq!(out[2], "Authorization: [redacted]");
        assert_eq!(out[3], "https://x.dev");
        assert_eq!(
            redact(&["-H", "X-Api-Key: abc"])[1],
            "X-Api-Key: [redacted]"
        );
        assert_eq!(redact(&["bearer", "abc"])[1], "[redacted]");
    }

    #[test]
    fn assignments_with_secret_names_are_hidden() {
        assert_eq!(redact(&["FOO_KEY=abc"])[0], "FOO_KEY=[redacted]");
        assert_eq!(redact(&["--password=abc"])[0], "--password=[redacted]");
        assert_eq!(
            redact(&["https://x.dev/a?token=abc&page=2"])[0],
            "https://x.dev/a?token=[redacted]&page=2"
        );
        assert_eq!(
            redact(&[r#"{"api_key":"abc","n":1}"#])[0],
            r#"{"api_key":[redacted],"n":1}"#
        );
    }

    #[test]
    fn values_after_secret_flags_are_hidden() {
        assert_eq!(redact(&["--token", "abc"])[1], "[redacted]");
        assert_eq!(redact(&["curl", "-u", "me:pw"])[2], "[redacted]");
        assert_eq!(
            redact(&["git", "push", "-u", "origin", "main"]),
            ["git", "push", "-u", "origin", "main"]
        );
    }

    #[test]
    fn shell_strings_are_scanned() {
        let out = redact(&[
            "bash",
            "-c",
            "curl -H 'Authorization: Bearer abc' --api-key def --user me:pw https://x.dev",
        ]);
        for secret in ["abc", "def", "me:pw"] {
            assert!(!out[2].contains(secret), "{secret} in {}", out[2]);
        }
        assert!(out[2].contains("https://x.dev"));
    }

    #[test]
    fn url_credentials_and_known_tokens_are_hidden() {
        assert_eq!(
            redact(&["https://me:pw@x.dev/a"])[0],
            "https://[redacted]@x.dev/a"
        );
        assert_eq!(
            redact(&["echo", "ghp_abcdefghijklmnopqrstuvwxyz"])[1],
            "[redacted]"
        );
        assert_eq!(redact(&["pip", "install", "sk-learn"])[2], "sk-learn");
    }

    #[test]
    fn ordinary_commands_are_unchanged() {
        for argv in [
            vec!["cargo", "test", "-p", "connor-backend", "--", "--nocapture"],
            vec!["ls", "-la", "/tmp/é"],
            vec!["env", "PWD=/tmp", "RUST_LOG=debug", "author=me"],
            vec!["echo", "a=b", "c:d", "é:é"],
        ] {
            assert_eq!(redact(&argv), argv);
        }
    }
}
