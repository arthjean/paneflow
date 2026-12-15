use std::fmt;
use std::ops::Range;

use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsoncError(String);

impl JsoncError {
    fn invalid(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for JsoncError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for JsoncError {}

pub fn parse(input: &str) -> Result<Value, JsoncError> {
    Parser::new(input).parse_document()?;
    let without_comments = strip_comments(input)?;
    let normalized = remove_trailing_commas(&without_comments)?;
    serde_json::from_str(&normalized)
        .map_err(|error| JsoncError::invalid(format!("invalid JSONC: {error}")))
}

fn ensure_only_entry_changed(updated: &str, expected: &Value) -> Result<(), JsoncError> {
    if parse(updated)? == *expected {
        Ok(())
    } else {
        Err(JsoncError::invalid(
            "refusing an edit that would change more than the targeted entry",
        ))
    }
}

pub fn remove_entry(
    input: &str,
    container_key: &str,
    entry_key: &str,
) -> Result<Option<String>, JsoncError> {
    let semantic = parse(input)?;
    let root = semantic
        .as_object()
        .ok_or_else(|| JsoncError::invalid("config root must be a JSON object"))?;
    let Some(container) = root.get(container_key) else {
        return Ok(None);
    };
    let container = container.as_object().ok_or_else(|| {
        JsoncError::invalid(format!("config key `{container_key}` must be an object"))
    })?;
    if !container.contains_key(entry_key) {
        return Ok(None);
    }
    let mut expected = root.clone();
    if let Some(Value::Object(container)) = expected.get_mut(container_key) {
        container.remove(entry_key);
    }

    let document = Parser::new(input).parse_document()?;
    let root_object = document
        .object
        .as_ref()
        .ok_or_else(|| JsoncError::invalid("config root must be a JSON object"))?;
    let container_index = member_index(root_object, container_key).ok_or_else(|| {
        JsoncError::invalid(format!("could not locate config key `{container_key}`"))
    })?;
    let container = root_object.members[container_index]
        .value
        .object
        .as_ref()
        .ok_or_else(|| {
            JsoncError::invalid(format!("config key `{container_key}` must be an object"))
        })?;
    let entry_index = member_index(container, entry_key)
        .ok_or_else(|| JsoncError::invalid(format!("could not locate entry `{entry_key}`")))?;
    let updated = remove_member(input, container, entry_index);
    ensure_only_entry_changed(&updated, &Value::Object(expected))?;
    Ok(Some(updated))
}

fn remove_member(input: &str, object: &ObjectNode, index: usize) -> String {
    let member = &object.members[index];
    let range = if let Some(comma) = &member.comma {
        member.start..comma.end
    } else if index > 0 {
        let previous = &object.members[index - 1];
        previous
            .comma
            .as_ref()
            .map_or(member.start..member.value.end, |comma| {
                comma.start..member.value.end
            })
    } else {
        member.start..member.value.end
    };
    apply_edits(input, vec![(range, String::new())])
}

fn apply_edits(input: &str, mut edits: Vec<(Range<usize>, String)>) -> String {
    edits.sort_by_key(|edit| std::cmp::Reverse(edit.0.start));
    let mut output = input.to_string();
    for (range, replacement) in edits {
        output.replace_range(range, &replacement);
    }
    output
}

fn member_index(object: &ObjectNode, key: &str) -> Option<usize> {
    object.members.iter().position(|member| member.key == key)
}

#[derive(Debug)]
struct Node {
    end: usize,
    object: Option<ObjectNode>,
}

#[derive(Debug)]
struct ObjectNode {
    members: Vec<Member>,
}

#[derive(Debug)]
struct Member {
    key: String,
    start: usize,
    value: Node,
    comma: Option<Range<usize>>,
}

pub const MAX_DEPTH: usize = 128;

struct Parser<'a> {
    input: &'a str,
    bytes: &'a [u8],
    position: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            input,
            bytes: input.as_bytes(),
            position: 0,
            depth: 0,
        }
    }

    fn nested<T>(
        &mut self,
        parse: impl FnOnce(&mut Self) -> Result<T, JsoncError>,
    ) -> Result<T, JsoncError> {
        if self.depth >= MAX_DEPTH {
            return Err(self.error(format!("nesting deeper than {MAX_DEPTH} levels")));
        }
        self.depth += 1;
        let parsed = parse(self);
        self.depth -= 1;
        parsed
    }

    fn parse_document(mut self) -> Result<Node, JsoncError> {
        self.skip_trivia()?;
        let node = self.parse_value()?;
        self.skip_trivia()?;
        if self.position != self.bytes.len() {
            return Err(self.error("unexpected content after root value"));
        }
        Ok(node)
    }

    fn parse_value(&mut self) -> Result<Node, JsoncError> {
        self.skip_trivia()?;
        match self.peek() {
            Some(b'{') => self.nested(Self::parse_object),
            Some(b'[') => self.nested(Self::parse_array),
            Some(b'"') => {
                self.parse_string()?;
                Ok(Node {
                    end: self.position,
                    object: None,
                })
            }
            Some(_) => self.parse_primitive(),
            None => Err(self.error("expected a JSON value")),
        }
    }

    fn parse_object(&mut self) -> Result<Node, JsoncError> {
        self.expect(b'{')?;
        let mut members: Vec<Member> = Vec::new();
        loop {
            self.skip_trivia()?;
            if self.peek() == Some(b'}') {
                self.position += 1;
                return Ok(Node {
                    end: self.position,
                    object: Some(ObjectNode { members }),
                });
            }

            let member_start = self.position;
            let key_range = self.parse_string()?;
            let key: String = serde_json::from_str(&self.input[key_range.clone()])
                .map_err(|error| self.error(format!("invalid object key: {error}")))?;
            if members.iter().any(|member| member.key == key) {
                return Err(self.error(format!("duplicate object key `{key}` is ambiguous")));
            }
            self.skip_trivia()?;
            self.expect(b':')?;
            let value = self.parse_value()?;
            self.skip_trivia()?;
            let comma = if self.peek() == Some(b',') {
                let comma = self.position..self.position + 1;
                self.position += 1;
                Some(comma)
            } else {
                None
            };
            members.push(Member {
                key,
                start: member_start,
                value,
                comma,
            });
            self.skip_trivia()?;
            if members.last().is_some_and(|member| member.comma.is_none())
                && self.peek() != Some(b'}')
            {
                return Err(self.error("expected `,` or `}` after object member"));
            }
        }
    }

    fn parse_array(&mut self) -> Result<Node, JsoncError> {
        self.expect(b'[')?;
        loop {
            self.skip_trivia()?;
            if self.peek() == Some(b']') {
                self.position += 1;
                return Ok(Node {
                    end: self.position,
                    object: None,
                });
            }
            self.parse_value()?;
            self.skip_trivia()?;
            if self.peek() == Some(b',') {
                self.position += 1;
                continue;
            }
            if self.peek() != Some(b']') {
                return Err(self.error("expected `,` or `]` after array value"));
            }
        }
    }

    fn parse_string(&mut self) -> Result<Range<usize>, JsoncError> {
        let start = self.position;
        self.expect(b'"')?;
        let mut escaped = false;
        while let Some(byte) = self.peek() {
            self.position += 1;
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                return Ok(start..self.position);
            }
        }
        Err(self.error("unterminated JSON string"))
    }

    fn parse_primitive(&mut self) -> Result<Node, JsoncError> {
        let start = self.position;
        while let Some(byte) = self.peek() {
            if byte.is_ascii_whitespace() || matches!(byte, b',' | b']' | b'}') {
                break;
            }
            if byte == b'/' && matches!(self.bytes.get(self.position + 1), Some(b'/') | Some(b'*'))
            {
                break;
            }
            self.position += 1;
        }
        if self.position == start {
            return Err(self.error("expected a JSON value"));
        }
        Ok(Node {
            end: self.position,
            object: None,
        })
    }

    fn skip_trivia(&mut self) -> Result<(), JsoncError> {
        loop {
            while self.peek().is_some_and(|byte| byte.is_ascii_whitespace()) {
                self.position += 1;
            }
            if self.bytes.get(self.position..self.position + 2) == Some(b"//") {
                self.position += 2;
                while self.peek().is_some_and(|byte| byte != b'\n') {
                    self.position += 1;
                }
                continue;
            }
            if self.bytes.get(self.position..self.position + 2) == Some(b"/*") {
                self.position += 2;
                let mut closed = false;
                while self.position + 1 < self.bytes.len() {
                    if self.bytes.get(self.position..self.position + 2) == Some(b"*/") {
                        self.position += 2;
                        closed = true;
                        break;
                    }
                    self.position += 1;
                }
                if !closed {
                    return Err(self.error("unterminated block comment"));
                }
                continue;
            }
            return Ok(());
        }
    }

    fn expect(&mut self, expected: u8) -> Result<(), JsoncError> {
        if self.peek() == Some(expected) {
            self.position += 1;
            Ok(())
        } else {
            Err(self.error(format!("expected `{}`", char::from(expected))))
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.position).copied()
    }

    fn error(&self, message: impl Into<String>) -> JsoncError {
        JsoncError::invalid(format!("{} at byte {}", message.into(), self.position))
    }
}

fn strip_comments(input: &str) -> Result<String, JsoncError> {
    let bytes = input.as_bytes();
    let mut output = bytes.to_vec();
    let mut position = 0;
    let mut in_string = false;
    let mut escaped = false;

    while position < bytes.len() {
        let byte = bytes[position];
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            position += 1;
            continue;
        }
        if byte == b'"' {
            in_string = true;
            position += 1;
            continue;
        }
        if bytes.get(position..position + 2) == Some(b"//") {
            output[position] = b' ';
            output[position + 1] = b' ';
            position += 2;
            while position < bytes.len() && bytes[position] != b'\n' {
                output[position] = b' ';
                position += 1;
            }
            continue;
        }
        if bytes.get(position..position + 2) == Some(b"/*") {
            output[position] = b' ';
            output[position + 1] = b' ';
            position += 2;
            let mut closed = false;
            while position < bytes.len() {
                if bytes.get(position..position + 2) == Some(b"*/") {
                    output[position] = b' ';
                    output[position + 1] = b' ';
                    position += 2;
                    closed = true;
                    break;
                }
                if bytes[position] != b'\n' && bytes[position] != b'\r' {
                    output[position] = b' ';
                }
                position += 1;
            }
            if !closed {
                return Err(JsoncError::invalid("unterminated block comment"));
            }
            continue;
        }
        position += 1;
    }
    String::from_utf8(output)
        .map_err(|error| JsoncError::invalid(format!("JSONC must remain UTF-8: {error}")))
}

fn remove_trailing_commas(input: &str) -> Result<String, JsoncError> {
    let bytes = input.as_bytes();
    let mut output = bytes.to_vec();
    let mut position = 0;
    let mut in_string = false;
    let mut escaped = false;
    while position < bytes.len() {
        let byte = bytes[position];
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            position += 1;
            continue;
        }
        if byte == b'"' {
            in_string = true;
            position += 1;
            continue;
        }
        if byte == b',' {
            let next = bytes[position + 1..]
                .iter()
                .copied()
                .find(|candidate| !candidate.is_ascii_whitespace());
            if matches!(next, Some(b'}') | Some(b']')) {
                output[position] = b' ';
                position += 1;
                continue;
            }
        }
        position += 1;
    }
    String::from_utf8(output)
        .map_err(|error| JsoncError::invalid(format!("JSONC must remain UTF-8: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn remove_preserves_comments_and_siblings() {
        let source = r#"{
  "mcp": {
    // existing provider
    "weather": { "command": ["weather-mcp"] },
    "paneflow": { "command": ["/p"] },
  },
  "theme": "dark",
}"#;
        let removed = remove_entry(source, "mcp", "paneflow").unwrap().unwrap();
        assert!(removed.contains("// existing provider"));
        assert!(removed.contains("weather-mcp"));
        assert!(removed.contains("\"theme\": \"dark\""));
        assert!(parse(&removed).unwrap()["mcp"].get("paneflow").is_none());
        assert_eq!(remove_entry(&removed, "mcp", "paneflow").unwrap(), None);
    }

    #[test]
    fn semantic_guard_refuses_an_edit_that_touches_anything_else() {
        let before = json!({ "mcp": { "paneflow": { "command": ["/p"] } }, "theme": "dark" });
        let drifted = r#"{ "mcp": { "paneflow": { "command": ["/p"] } }, "theme": "light" }"#;
        assert!(ensure_only_entry_changed(drifted, &before).is_err());
        let same = r#"{ "mcp": { "paneflow": { "command": ["/p"] } }, "theme": "dark" }"#;
        assert!(ensure_only_entry_changed(same, &before).is_ok());
    }

    #[test]
    fn nesting_past_the_depth_limit_is_an_error_not_a_stack_overflow() {
        let deep_arrays = format!("{}{}", "[".repeat(10_000), "]".repeat(10_000));
        let error = parse(&deep_arrays).expect_err("too deep");
        assert!(
            error.to_string().contains("nesting deeper than 128"),
            "{error}"
        );

        let deep_objects = format!("{}1{}", "{\"a\":".repeat(10_000), "}".repeat(10_000));
        assert!(parse(&deep_objects).is_err());
        assert!(remove_entry(&deep_objects, "mcp", "paneflow").is_err());

        let at_limit = format!("{}{}", "[".repeat(MAX_DEPTH), "]".repeat(MAX_DEPTH));
        assert!(Parser::new(&at_limit).parse_document().is_ok());
    }

    #[test]
    fn invalid_boundaries_and_duplicate_keys_are_refused() {
        assert!(remove_entry("[]", "mcp", "paneflow").is_err());
        assert!(remove_entry("{\"mcp\": 1}", "mcp", "paneflow").is_err());
        assert!(remove_entry("{\"mcp\": {}, \"mcp\": {}}", "mcp", "paneflow").is_err());
        let duplicate_current =
            r#"{"mcp":{"paneflow":{"command":["/old"]},"paneflow":{"command":["/old"]}}}"#;
        assert!(parse(duplicate_current).is_err());
        assert!(remove_entry(duplicate_current, "mcp", "paneflow").is_err());
        assert!(parse("{/* unterminated").is_err());
    }
}
