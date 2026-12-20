//! Command aliases: short names that stand for a longer command line.
//!
//! An alias body is kept as the text the user typed and split into words
//! with the shell's [`Quoting`] rules each time it is used, so quoting inside
//! the body works as it would on a typed line.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;

use crate::parse::{parse_command_line, CommandLine, Quoting};
use crate::shell::ShellError;

/// A table of aliases, sorted by name.
#[derive(Debug, Clone)]
pub struct Aliases {
    defs: BTreeMap<String, String>,
    /// The rules alias bodies are split with.
    quoting: Quoting,
}

impl Aliases {
    /// An empty table whose bodies are split with `quoting`.
    pub const fn new(quoting: Quoting) -> Self {
        Self {
            defs: BTreeMap::new(),
            quoting,
        }
    }

    /// Define (or redefine) `name` as `body`.
    ///
    /// # Errors
    ///
    /// Returns a message for the user if the name isn't a valid alias name
    /// or the body can't be split into words.
    pub fn set(&mut self, name: &str, body: &str) -> Result<(), String> {
        check_name(name)?;
        self.quoting
            .split(body)
            .map_err(|e| format!("{name}: {e}"))?;
        self.defs.insert(name.to_string(), body.to_string());
        Ok(())
    }

    /// Define an alias without checking it, to test what a broken one does.
    #[cfg(test)]
    pub fn set_unchecked(&mut self, name: &str, body: &str) {
        self.defs.insert(name.to_string(), body.to_string());
    }

    /// The body of alias `name`, if there is one.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.defs.get(name).map(String::as_str)
    }

    /// Remove alias `name`; returns whether it existed.
    pub fn remove(&mut self, name: &str) -> bool {
        self.defs.remove(name).is_some()
    }

    /// Remove all aliases.
    pub fn clear(&mut self) {
        self.defs.clear();
    }

    /// All aliases as `(name, body)`, sorted by name.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.defs.iter().map(|(n, b)| (n.as_str(), b.as_str()))
    }

    /// Replace the first word of `line` while it is an alias.
    ///
    /// The result of an expansion is checked again, so one alias can refer
    /// to another, but an alias is never expanded inside its own expansion:
    /// `ls='ls -F'` works and `a='b'`, `b='a'` can't loop. Only the first
    /// word is looked at, and not at all if any part of it was quoted
    /// (`'ll'`, `\ll`), as in bash; that holds for the first word of an
    /// alias body too. An alias with an empty body ends expansion, so the
    /// word after it is not looked up. The result can be empty (an empty
    /// body and no further words).
    ///
    /// # Errors
    ///
    /// Returns [`ShellError::InvalidInput`] if an alias body can't be split
    /// into words.
    pub fn expand(&self, line: &CommandLine) -> Result<Vec<OsString>, ShellError> {
        let mut words = line.words.clone();
        let mut quoted = line.first_word_quoted;
        let mut used = BTreeSet::new();
        while let Some((name, body)) = words
            .first()
            .filter(|_| !quoted)
            .and_then(|w| w.to_str())
            .and_then(|w| self.defs.get_key_value(w))
        {
            if !used.insert(name.as_str()) {
                break;
            }
            let body = parse_command_line(body, self.quoting)
                .map_err(|e| ShellError::InvalidInput(format!("alias {name}: {e}")))?;
            // After an empty body, the next word was never in command position.
            quoted = body.first_word_quoted || body.words.is_empty();
            let mut expanded = body.words;
            expanded.extend(words.into_iter().skip(1));
            words = expanded;
        }
        Ok(words)
    }
}

/// Check that `name` can be used as an alias name.
///
/// It must be non-empty, must not start with `-` (it would look like an
/// option) or `#` (a comment), and must not contain `=`, quotes,
/// backslashes, backticks, whitespace or control characters. Typed
/// unquoted, such a name couldn't reach the alias table as it is.
///
/// # Errors
///
/// Returns a message for the user if it can't.
pub fn check_name(name: &str) -> Result<(), String> {
    let bad = name.is_empty()
        || name.starts_with('-')
        || name.starts_with('#')
        || name.chars().any(|c| {
            c.is_whitespace() || c.is_control() || matches!(c, '=' | '\'' | '"' | '\\' | '`')
        });
    if bad {
        Err(format!("'{name}': invalid alias name"))
    } else {
        Ok(())
    }
}

/// `name='body'`, quoted for `quoting` so that typing `alias` and this text
/// defines the same alias again.
pub fn definition(name: &str, body: &str, quoting: Quoting) -> String {
    let body = match quoting {
        Quoting::Posix => body.replace('\'', r"'\''"),
        Quoting::PowerShell => body.replace('\'', "''"),
    };
    format!("{name}='{body}'")
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn table(defs: &[(&str, &str)]) -> Aliases {
        let mut a = Aliases::new(Quoting::Posix);
        for (name, body) in defs {
            a.set(name, body).unwrap();
        }
        a
    }

    fn expand(a: &Aliases, line: &str) -> Vec<String> {
        a.expand(&parse_command_line(line, a.quoting).unwrap())
            .unwrap()
            .into_iter()
            .map(|w| w.into_string().unwrap())
            .collect()
    }

    #[test]
    fn expands_first_word() {
        let a = table(&[("ll", "ls -l")]);
        assert_eq!(expand(&a, "ll foo"), ["ls", "-l", "foo"]);
    }

    #[test]
    fn only_first_word_is_expanded() {
        let a = table(&[("ll", "ls -l")]);
        assert_eq!(expand(&a, "echo ll"), ["echo", "ll"]);
    }

    #[test]
    fn no_alias_leaves_words_alone() {
        let a = table(&[("ll", "ls -l")]);
        assert_eq!(expand(&a, "ls 'a b'"), ["ls", "a b"]);
        assert_eq!(expand(&a, ""), Vec::<String>::new());
    }

    #[test]
    fn quoting_inside_body() {
        let a = table(&[("hi", r#"say "hello there" 'it''s'"#)]);
        assert_eq!(expand(&a, "hi now"), ["say", "hello there", "its", "now"]);
    }

    #[test]
    fn self_reference_expands_once() {
        let a = table(&[("ls", "ls -F")]);
        assert_eq!(expand(&a, "ls x"), ["ls", "-F", "x"]);
    }

    #[test]
    fn aliases_chain() {
        let a = table(&[("a", "b 1"), ("b", "c 2")]);
        assert_eq!(expand(&a, "a 0"), ["c", "2", "1", "0"]);
    }

    #[test]
    fn mutual_reference_stops() {
        let a = table(&[("a", "b x"), ("b", "a y")]);
        assert_eq!(expand(&a, "a"), ["a", "y", "x"]);
    }

    #[test]
    fn empty_body_drops_the_word() {
        let a = table(&[("nothing", "")]);
        assert_eq!(expand(&a, "nothing"), Vec::<String>::new());
        assert_eq!(expand(&a, "nothing ls"), ["ls"]);
    }

    #[test]
    fn quoted_first_word_is_not_expanded() {
        let a = table(&[("ll", "ls -l")]);
        for line in ["'ll' x", "\"ll\" x", r"\ll x", "l'l' x"] {
            assert_eq!(expand(&a, line), ["ll", "x"], "{line:?}");
        }
        assert_eq!(expand(&a, "ll 'x'"), ["ls", "-l", "x"]);
    }

    #[test]
    fn quoted_first_word_in_body_is_not_expanded() {
        let a = table(&[("a", "'b' 1"), ("b", "c 2")]);
        assert_eq!(expand(&a, "a"), ["b", "1"]);
        let a = table(&[("a", "b 1"), ("b", "c 2")]);
        assert_eq!(expand(&a, "a"), ["c", "2", "1"]);
    }

    #[test]
    fn empty_body_stops_expansion() {
        let a = table(&[("nothing", ""), ("ll", "ls -l")]);
        assert_eq!(expand(&a, "nothing ll"), ["ll"]);
    }

    #[test]
    fn set_rejects_bad_names() {
        let mut a = Aliases::new(Quoting::Posix);
        for name in [
            "", "-x", "#x", "a=b", "a b", "a'b", "a\"b", "a\\b", "a\tb", "a`b",
        ] {
            assert!(a.set(name, "ls").is_err(), "{name:?} should be rejected");
        }
        assert!(a.set("ll", "ls").is_ok());
        assert!(a.set("ll.2_x", "ls").is_ok());
    }

    #[test]
    fn set_rejects_unparsable_body() {
        let mut a = Aliases::new(Quoting::Posix);
        let err = a.set("bad", "echo 'oops").unwrap_err();
        assert!(err.starts_with("bad: "), "{err}");
        assert_eq!(a.get("bad"), None);
    }

    #[test]
    fn set_replaces_and_remove_and_clear() {
        let mut a = table(&[("x", "one"), ("y", "two")]);
        a.set("x", "three").unwrap();
        assert_eq!(a.get("x"), Some("three"));
        assert!(a.remove("x"));
        assert!(!a.remove("x"));
        a.clear();
        assert_eq!(a.iter().count(), 0);
    }

    #[test]
    fn iter_is_sorted() {
        let a = table(&[("b", "2"), ("a", "1")]);
        assert_eq!(a.iter().collect::<Vec<_>>(), [("a", "1"), ("b", "2")]);
    }

    #[test]
    fn definition_round_trips() {
        for quoting in [Quoting::Posix, Quoting::PowerShell] {
            for body in [
                "ls -l",
                "echo it's",
                "say \"hi\"",
                "",
                r"a\nb",
                "a`tb",
                "''",
            ] {
                let def = definition("x", body, quoting);
                let words = quoting.split(&def).unwrap();
                assert_eq!(words, [OsString::from(format!("x={body}"))], "{def}");
            }
            assert_eq!(definition("ll", "ls -l", quoting), "ll='ls -l'");
        }
        assert_eq!(definition("x", "it's", Quoting::PowerShell), "x='it''s'");
    }

    #[test]
    fn powershell_bodies() {
        let mut a = Aliases::new(Quoting::PowerShell);
        a.set("cdu", r"cd C:\Users 'it''s' a`tb").unwrap();
        assert_eq!(
            expand(&a, "cdu x"),
            ["cd", r"C:\Users", "it's", "a\tb", "x"]
        );
        assert_eq!(expand(&a, "`cdu x"), ["cdu", "x"]);
        assert!(a.set("bad", "echo \"oops").is_err());
    }
}
