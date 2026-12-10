use super::{FlagAction, FlagValues, Rule, UntrustedReason};

pub(super) struct FlagRead {
    pub action: FlagAction,
    pub consumed: usize,
}

pub(super) fn is_flag(argument: &str) -> bool {
    argument.starts_with('-')
}

pub(super) fn read_flag(
    rule: &Rule,
    arguments: &[String],
    index: usize,
) -> Result<FlagRead, UntrustedReason> {
    let token = arguments[index].as_str();
    let (name, inline) = match token.strip_prefix("--").and_then(|_| token.split_once('=')) {
        Some((name, value)) => (name, Some(value)),
        None => (token, None),
    };
    let flag = rule.flag(name).ok_or(UntrustedReason::FlagNotListed)?;
    if flag.action == FlagAction::Refuse {
        return Err(UntrustedReason::FlagRefused);
    }
    let next = arguments.get(index + 1).map(String::as_str);
    let consumed = match (flag.values, inline) {
        (FlagValues::None, Some(_)) => return Err(UntrustedReason::FlagValue),
        (FlagValues::None, None) => 1,
        (FlagValues::One | FlagValues::Optional, Some(_)) => 1,
        (FlagValues::One, None) => match next {
            Some(_) => 2,
            None => return Err(UntrustedReason::FlagValue),
        },
        (FlagValues::Optional, None) => match next {
            Some(value) if !is_flag(value) => 2,
            _ => 1,
        },
        (FlagValues::Many, _) => {
            1 + arguments[index + 1..]
                .iter()
                .take_while(|value| !is_flag(value))
                .count()
        }
    };
    Ok(FlagRead {
        action: flag.action,
        consumed,
    })
}
