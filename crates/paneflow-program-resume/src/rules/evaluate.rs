use super::flags::{is_flag, read_flag};
use super::matcher::MatchContext;
use super::{FlagAction, PathStyle, Rule, UntrustedReason};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EvaluationContext<'a> {
    pub style: PathStyle,
    pub home: Option<&'a str>,
    pub cwd: Option<&'a str>,
    pub pathext: Option<&'a str>,
}

impl<'a> EvaluationContext<'a> {
    pub const fn new(style: PathStyle) -> Self {
        Self {
            style,
            home: None,
            cwd: None,
            pathext: None,
        }
    }

    pub const fn with_home(self, home: &'a str) -> Self {
        Self {
            home: Some(home),
            ..self
        }
    }

    pub const fn with_cwd(self, cwd: &'a str) -> Self {
        Self {
            cwd: Some(cwd),
            ..self
        }
    }

    pub const fn with_pathext(self, pathext: &'a str) -> Self {
        Self {
            pathext: Some(pathext),
            ..self
        }
    }

    fn matching(&self, detect: bool) -> MatchContext<'a> {
        MatchContext {
            style: self.style,
            home: self.home,
            cwd: self.cwd,
            detect,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Trusted {
        rule: String,
        command: Vec<String>,
    },
    Untrusted {
        rule: Option<String>,
        reason: UntrustedReason,
    },
}

impl Verdict {
    pub fn reason(&self) -> Option<UntrustedReason> {
        match self {
            Self::Trusted { .. } => None,
            Self::Untrusted { reason, .. } => Some(*reason),
        }
    }

    pub fn command(&self) -> Option<&[String]> {
        match self {
            Self::Trusted { command, .. } => Some(command),
            Self::Untrusted { .. } => None,
        }
    }
}

struct ProgramMatch<'r> {
    by_path: bool,
    name: &'r str,
}

fn program_match<'r>(
    rule: &'r Rule,
    program: &str,
    context: &EvaluationContext<'_>,
) -> Option<ProgramMatch<'r>> {
    let style = context.style;
    let mut by_name = None;
    for name in rule.program_names() {
        if style.is_absolute(name) {
            if style.is_absolute(program) && style.same_path(name, program) {
                return Some(ProgramMatch {
                    by_path: true,
                    name,
                });
            }
            continue;
        }
        let file_name = if style.is_absolute(program) {
            if style == PathStyle::Windows && !style.has_drive(program) {
                continue;
            }
            style.file_name(program)
        } else if style.is_bare_name(program) {
            program
        } else {
            continue;
        };
        let stem = style.program_name(file_name, context.pathext);
        if by_name.is_none() && (style.same_name(stem, name) || style.same_name(file_name, name)) {
            by_name = Some(ProgramMatch {
                by_path: false,
                name,
            });
        }
    }
    by_name
}

fn judge<'r>(
    rules: &'r [Rule],
    argv: &[String],
    context: &EvaluationContext<'_>,
    detect: bool,
    evaluate: impl Fn(&'r Rule, &str) -> Result<Vec<String>, UntrustedReason>,
) -> Verdict {
    let Some(program) = argv.first() else {
        return Verdict::Untrusted {
            rule: None,
            reason: UntrustedReason::NoRule,
        };
    };
    let mut candidates: Vec<(&Rule, ProgramMatch<'_>)> = rules
        .iter()
        .filter(|rule| rule.detect == detect)
        .filter_map(|rule| program_match(rule, program, context).map(|found| (rule, found)))
        .collect();
    candidates.sort_by_key(|(_, found)| !found.by_path);
    let mut first_failure = None;
    for (rule, found) in candidates {
        match evaluate(rule, found.name) {
            Ok(command) => {
                return Verdict::Trusted {
                    rule: rule.name.clone(),
                    command,
                };
            }
            Err(UntrustedReason::NoRule) => {}
            Err(reason) => {
                first_failure.get_or_insert((rule.name.clone(), reason));
            }
        }
    }
    match first_failure {
        Some((rule, reason)) => Verdict::Untrusted {
            rule: Some(rule),
            reason,
        },
        None => Verdict::Untrusted {
            rule: None,
            reason: UntrustedReason::NoRule,
        },
    }
}

pub fn evaluate_reported(
    rules: &[Rule],
    argv: &[String],
    context: &EvaluationContext<'_>,
) -> Verdict {
    judge(rules, argv, context, false, |rule, _| {
        reported(rule, argv, context)
    })
}

pub fn evaluate_detected(
    rules: &[Rule],
    argv: &[String],
    context: &EvaluationContext<'_>,
) -> Verdict {
    let end = argv
        .iter()
        .rposition(|argument| !argument.is_empty())
        .map_or(0, |last| last + 1);
    let argv = &argv[..end];
    judge(rules, argv, context, true, |rule, name| {
        detected(rule, name, argv, context)
    })
}

fn reported(
    rule: &Rule,
    argv: &[String],
    context: &EvaluationContext<'_>,
) -> Result<Vec<String>, UntrustedReason> {
    let words = rule.command.len();
    if argv.len() < words {
        return Err(UntrustedReason::NoRule);
    }
    let matching = context.matching(false);
    let named = rule.command[1..]
        .iter()
        .zip(&argv[1..words])
        .all(|(word, argument)| word.matches_in(argument, &matching));
    if !named {
        return Err(UntrustedReason::NoRule);
    }
    let rest = &argv[words..];
    let mut command = argv[..words].to_vec();
    if rule.flags.is_none() {
        if !rest.is_empty() {
            return Err(UntrustedReason::FlagsDiffer);
        }
    } else {
        let mut index = 0;
        let mut first_plain = true;
        while index < rest.len() {
            let argument = rest[index].as_str();
            if argument == "--" {
                break;
            }
            if is_flag(argument) {
                let read = read_flag(rule, rest, index)?;
                if read.action == FlagAction::Keep {
                    command.extend_from_slice(&rest[index..index + read.consumed]);
                }
                index += read.consumed;
                continue;
            }
            if first_plain {
                first_plain = false;
                if rule.except.iter().any(|word| word == argument) {
                    return Err(UntrustedReason::WordExcepted);
                }
            }
            index += 1;
        }
    }
    directory_allowed(rule, context)?;
    Ok(command)
}

fn detected(
    rule: &Rule,
    name: &str,
    argv: &[String],
    context: &EvaluationContext<'_>,
) -> Result<Vec<String>, UntrustedReason> {
    let matching = context.matching(true);
    let words = &rule.command[1..];
    let mut restore = vec![name.to_owned()];
    let mut next_word = 0;
    let mut first_plain = true;
    let mut index = 1;
    while index < argv.len() {
        let argument = argv[index].as_str();
        if is_flag(argument) {
            if rule.flags.is_none() {
                return Err(UntrustedReason::FlagNotListed);
            }
            let read = read_flag(rule, argv, index)?;
            if read.action == FlagAction::Keep {
                restore.extend_from_slice(&argv[index..index + read.consumed]);
            }
            index += read.consumed;
            continue;
        }
        if first_plain {
            first_plain = false;
            if rule.except.iter().any(|word| word == argument) {
                return Err(UntrustedReason::WordExcepted);
            }
        }
        match words.get(next_word) {
            Some(word) if word.matches_in(argument, &matching) => {
                restore.push(argument.to_owned());
                next_word += 1;
            }
            Some(_) => return Err(UntrustedReason::NoRule),
            None => return Err(UntrustedReason::ExtraArgument),
        }
        index += 1;
    }
    if next_word < words.len() {
        return Err(UntrustedReason::NoRule);
    }
    directory_allowed(rule, context)?;
    Ok(rule.run.clone().unwrap_or(restore))
}

fn directory_allowed(rule: &Rule, context: &EvaluationContext<'_>) -> Result<(), UntrustedReason> {
    if rule.dir.is_empty() {
        return Ok(());
    }
    let style = context.style;
    let Some(cwd) = context.cwd.filter(|cwd| style.is_absolute(cwd)) else {
        return Err(UntrustedReason::DirNotAllowed);
    };
    if style.has_parent_component(cwd) {
        return Err(UntrustedReason::DirNotAllowed);
    }
    let allowed = rule.dir.iter().any(|dir| {
        style
            .expand_home(dir, context.home)
            .is_some_and(|dir| style.is_at_or_inside(&dir, cwd))
    });
    if allowed {
        Ok(())
    } else {
        Err(UntrustedReason::DirNotAllowed)
    }
}
