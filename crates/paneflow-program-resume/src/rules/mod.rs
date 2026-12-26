mod combine;
mod evaluate;
mod flags;
mod load;
mod matcher;
mod path;
mod program;

use std::collections::BTreeMap;

pub use combine::{BuiltinRule, CombineOptions, NotInForce, NotInForceCause, RuleSet, combine};
pub use evaluate::{EvaluationContext, Verdict, evaluate_detected, evaluate_reported};
pub use load::RuleError;
pub use path::{DEFAULT_PATHEXT, PathStyle};
pub use program::{
    Fact, FileView, OwnerFacts, ParentKind, ParentProgram, ProgramCheck, check_program,
    first_plain_argument, is_interpreter, is_shell, resolve_program,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub name: String,
    pub command: Vec<Word>,
    pub flags: Option<BTreeMap<String, FlagRule>>,
    pub except: Vec<String>,
    pub dir: Vec<String>,
    pub detect: bool,
    pub run: Option<Vec<String>>,
    pub variables: BTreeMap<String, bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Word {
    Literal(Vec<String>),
    Match(Matcher),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Matcher {
    Uuid { prefix: String },
    Id { prefix: String },
    Name { prefix: String },
    Under { dir: String },
    Absolute,
    Any,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlagAction {
    Keep,
    Drop,
    Refuse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlagValues {
    None,
    One,
    Optional,
    Many,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlagRule {
    pub action: FlagAction,
    pub values: FlagValues,
    pub aliases: Vec<String>,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum UntrustedReason {
    NoRule,
    ProgramDiffers,
    ProgramNotFound,
    ProgramInDir,
    Wrapped,
    FlagNotListed,
    FlagRefused,
    FlagValue,
    WordExcepted,
    FlagsDiffer,
    ExtraArgument,
    DirNotAllowed,
    LaunchUnreadable,
    ConfigIncomplete,
}

impl UntrustedReason {
    pub const ALL: [Self; 14] = [
        Self::NoRule,
        Self::ProgramDiffers,
        Self::ProgramNotFound,
        Self::ProgramInDir,
        Self::Wrapped,
        Self::FlagNotListed,
        Self::FlagRefused,
        Self::FlagValue,
        Self::WordExcepted,
        Self::FlagsDiffer,
        Self::ExtraArgument,
        Self::DirNotAllowed,
        Self::LaunchUnreadable,
        Self::ConfigIncomplete,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoRule => "no_rule",
            Self::ProgramDiffers => "program_differs",
            Self::ProgramNotFound => "program_not_found",
            Self::ProgramInDir => "program_in_dir",
            Self::Wrapped => "wrapped",
            Self::FlagNotListed => "flag_not_listed",
            Self::FlagRefused => "flag_refused",
            Self::FlagValue => "flag_value",
            Self::WordExcepted => "word_excepted",
            Self::FlagsDiffer => "flags_differ",
            Self::ExtraArgument => "extra_argument",
            Self::DirNotAllowed => "dir_not_allowed",
            Self::LaunchUnreadable => "launch_unreadable",
            Self::ConfigIncomplete => "config_incomplete",
        }
    }
}

impl std::fmt::Display for UntrustedReason {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl Rule {
    pub fn from_json(
        name: &str,
        value: &serde_json::Value,
        path: &str,
        style: PathStyle,
    ) -> Result<Self, RuleError> {
        load::rule_from_json(name, value, path, style)
    }

    pub fn to_json(&self) -> serde_json::Value {
        load::rule_to_json(self)
    }

    pub fn kept_variables(&self) -> impl Iterator<Item = &str> {
        self.variables
            .iter()
            .filter(|(_, kept)| **kept)
            .map(|(name, _)| name.as_str())
    }

    pub fn program_names(&self) -> &[String] {
        match self.command.first() {
            Some(Word::Literal(names)) => names,
            _ => &[],
        }
    }

    pub fn flag(&self, spelled: &str) -> Option<&FlagRule> {
        let flags = self.flags.as_ref()?;
        flags.get(spelled).or_else(|| {
            flags
                .values()
                .find(|flag| flag.aliases.iter().any(|alias| alias == spelled))
        })
    }
}
