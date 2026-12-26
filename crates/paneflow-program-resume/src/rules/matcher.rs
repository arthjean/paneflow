use super::{Matcher, PathStyle, Word};

pub(super) struct MatchContext<'a> {
    pub style: PathStyle,
    pub home: Option<&'a str>,
    pub cwd: Option<&'a str>,
    pub detect: bool,
}

impl Matcher {
    pub fn matches(&self, argument: &str, style: PathStyle, home: Option<&str>) -> bool {
        self.matches_in(
            argument,
            &MatchContext {
                style,
                home,
                cwd: None,
                detect: false,
            },
        )
    }

    pub(super) fn matches_in(&self, argument: &str, context: &MatchContext<'_>) -> bool {
        match self {
            Self::Uuid { prefix } => argument.strip_prefix(prefix.as_str()).is_some_and(is_uuid),
            Self::Id { prefix } => argument.strip_prefix(prefix.as_str()).is_some_and(is_id),
            Self::Name { prefix } => argument.strip_prefix(prefix.as_str()).is_some_and(is_name),
            Self::Any => !argument.is_empty() && !argument.starts_with('-'),
            Self::Under { dir } => under(dir, argument, context),
            Self::Absolute => {
                context.style.is_absolute(argument)
                    && !context.style.has_parent_component(argument)
                    && (context.style != PathStyle::Unix || context.style.is_inside("/", argument))
            }
        }
    }
}

impl Word {
    pub(super) fn matches_in(&self, argument: &str, context: &MatchContext<'_>) -> bool {
        match self {
            Self::Literal(words) => words.iter().any(|word| word == argument),
            Self::Match(matcher) => matcher.matches_in(argument, context),
        }
    }
}

fn is_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

fn is_id(text: &str) -> bool {
    (1..=128).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn is_name(text: &str) -> bool {
    (1..=128).contains(&text.len())
        && !text.starts_with('-')
        && !text.starts_with('/')
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'/'))
        && !text.split('/').any(|component| component == "..")
}

fn under(dir: &str, argument: &str, context: &MatchContext<'_>) -> bool {
    let style = context.style;
    if argument.is_empty() || style.has_parent_component(argument) {
        return false;
    }
    let Some(dir) = style.expand_home(dir, context.home) else {
        return false;
    };
    let path = if style.is_absolute(argument) {
        argument.to_owned()
    } else if context.detect
        && style.is_relative(argument)
        && !argument.starts_with('-')
        && !argument.starts_with('~')
    {
        match context.cwd {
            Some(cwd) if style.is_absolute(cwd) && !style.has_parent_component(cwd) => {
                style.join(cwd, argument)
            }
            _ => return false,
        }
    } else {
        return false;
    };
    style.is_inside(&dir, &path)
}
