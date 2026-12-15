use crate::unchained::events::models::{CommandActor, CommandRequest, CommandSource};

#[cfg(feature = "server_registration")]
pub(crate) fn valid_rpc_line(line: &str) -> bool {
    !line.contains(['\0', '\r', '\n']) && line.encode_utf16().count() < 8192
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub name: String,
    pub args: Vec<String>,
    pub raw_args: String,
}

impl Command {
    pub(crate) fn from_words(content: &str, name: String, args: Vec<String>) -> Self {
        Self { name, args, raw_args: raw_arguments(content).to_owned() }
    }

    pub fn into_request(self, actor: CommandActor, source: CommandSource) -> CommandRequest {
        CommandRequest { name: self.name, args: self.args, raw_args: self.raw_args, actor, source }
    }
}

pub fn parse_command(content: &str) -> Option<Command> {
    let (name, args) = command_words(content)?;
    Some(Command::from_words(content, name, args))
}

/// Validate the entire line before deciding whether the native console can handle it.
pub(crate) fn command_words(content: &str) -> Option<(String, Vec<String>)> {
    let mut words = shlex::Shlex::new(content);
    let mut name = words.next()?;
    let args = words.by_ref().collect();
    if words.had_error { return None; }
    if name.is_ascii() {
        name.make_ascii_lowercase();
    } else {
        name = name.to_lowercase();
    }
    Some((name, args))
}

// shlex validates and decodes the words but doesn't expose their original spans.
fn raw_arguments(mut line: &str) -> &str {
    const SPACE: [char; 3] = [' ', '\t', '\n'];
    line = line.trim_start_matches(SPACE);
    while line.starts_with('#') {
        let Some((_, rest)) = line.split_once('\n') else { return "" };
        line = rest.trim_start_matches(SPACE);
    }

    let mut chars = line.chars();
    let mut quote = None;
    while let Some(ch) = chars.next() {
        match (quote, ch) {
            (Some(q), c) if q == c => quote = None,
            (Some('\''), _) => {}
            (_, '\\') => { chars.next(); }
            (None, '\'' | '"') => quote = Some(ch),
            (None, c) if SPACE.contains(&c) => return chars.as_str().trim(),
            _ => {}
        }
    }
    ""
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test_case::test_case("SaY \"Hello World\" Foo", "say", &["Hello World", "Foo"], "\"Hello World\" Foo"; "lowercase_name_only")]
    #[test_case::test_case("  😀", "😀", &[], ""; "unicode_name_without_args")]
    #[test_case::test_case(" \t😀 \"héllo 世界\"", "😀", &["héllo 世界"], "\"héllo 世界\""; "unicode_quoted_argument")]
    #[test_case::test_case("\"😀\"", "😀", &[], ""; "quoted_name_without_args")]
    #[test_case::test_case("\"😀\" trailing", "😀", &["trailing"], "trailing"; "quoted_name_with_args")]
    #[test_case::test_case("\"say stuff\" arg", "say stuff", &["arg"], "arg"; "spaces_in_name")]
    #[test_case::test_case("sa\\y hello", "say", &["hello"], "hello"; "escaped_name_character")]
    #[test_case::test_case("say\\ stuff '世界'", "say stuff", &["世界"], "'世界'"; "escaped_name_space")]
    #[test_case::test_case("\"sa\\\"y\" arg", "sa\"y", &["arg"], "arg"; "escaped_quote")]
    #[test_case::test_case("'sa\\y' arg", "sa\\y", &["arg"], "arg"; "single_quoted_backslash")]
    #[test_case::test_case("say\\\nmore x", "saymore", &["x"], "x"; "continued_name")]
    #[test_case::test_case("# skip\nsay hello", "say", &["hello"], "hello"; "leading_comment")]
    #[test_case::test_case("say # skip\nhello", "say", &["hello"], "# skip\nhello"; "argument_comment")]
    #[test_case::test_case("say\r arg", "say\r", &["arg"], "arg"; "carriage_return_in_name")]
    #[test_case::test_case("  '' x", "", &["x"], "x"; "empty_quoted_name")]
    #[test_case::test_case("\\\n x", "", &["x"], "x"; "empty_continued_name")]
    #[test_case::test_case("say \"a\\\nb\"", "say", &["ab"], "\"a\\\nb\""; "continued_argument")]
    #[test_case::test_case(" \t say  \"hello world\" --flag \n", "say", &["hello world", "--flag"], "\"hello world\" --flag"; "surrounding_whitespace")]
    fn command_parser_preserves_raw_argument_spans(input: &str, name: &str, args: &[&str], raw: &str) {
        let expected = Command {
            name: name.to_owned(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            raw_args: raw.to_owned(),
        };
        assert_eq!(parse_command(input), Some(expected));
    }

    #[test_case::test_case(""; "empty")]
    #[test_case::test_case(" \t\n"; "whitespace")]
    #[test_case::test_case("# only a comment"; "comment")]
    #[test_case::test_case("say \"unterminated"; "unclosed_double_quote")]
    #[test_case::test_case("say trailing\\"; "trailing_escape")]
    #[test_case::test_case("'broken"; "unclosed_single_quote")]
    fn command_parser_ignores_empty_and_malformed_input(input: &str) {
        assert!(parse_command(input).is_none());
    }
}
