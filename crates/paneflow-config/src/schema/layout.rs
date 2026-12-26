use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub struct CommandDefinition {
    pub name: String,
    pub description: Option<String>,
    pub keywords: Vec<String>,
    pub target: CommandTarget,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(untagged)]
pub enum CommandTarget {
    Workspace { workspace: WorkspaceDefinition },
    Shell { command: String },
}

impl CommandDefinition {
    pub fn workspace(&self) -> Option<&WorkspaceDefinition> {
        match &self.target {
            CommandTarget::Workspace { workspace } => Some(workspace),
            CommandTarget::Shell { .. } => None,
        }
    }

    pub fn workspace_mut(&mut self) -> Option<&mut WorkspaceDefinition> {
        match &mut self.target {
            CommandTarget::Workspace { workspace } => Some(workspace),
            CommandTarget::Shell { .. } => None,
        }
    }

    pub fn shell_command(&self) -> Option<&str> {
        match &self.target {
            CommandTarget::Shell { command } => Some(command),
            CommandTarget::Workspace { .. } => None,
        }
    }
}

impl Serialize for CommandDefinition {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let mut state = serializer.serialize_struct("CommandDefinition", 5)?;
        state.serialize_field("name", &self.name)?;
        state.serialize_field("description", &self.description)?;
        state.serialize_field("keywords", &self.keywords)?;
        match &self.target {
            CommandTarget::Workspace { workspace } => {
                state.serialize_field("workspace", &Some(workspace))?;
                state.serialize_field("command", &Option::<&str>::None)?;
            }
            CommandTarget::Shell { command } => {
                state.serialize_field("workspace", &Option::<&WorkspaceDefinition>::None)?;
                state.serialize_field("command", &Some(command.as_str()))?;
            }
        }
        state.end()
    }
}

impl<'de> Deserialize<'de> for CommandDefinition {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct RawCommandDefinition {
            name: String,
            description: Option<String>,
            #[serde(default)]
            keywords: Vec<String>,
            workspace: Option<WorkspaceDefinition>,
            command: Option<String>,
        }

        let raw = RawCommandDefinition::deserialize(deserializer)?;
        if raw.name.trim().is_empty() {
            return Err(serde::de::Error::custom("command name must not be blank"));
        }

        let target = match (raw.workspace, raw.command) {
            (Some(workspace), None) => CommandTarget::Workspace { workspace },
            (None, Some(command)) if !command.trim().is_empty() => CommandTarget::Shell { command },
            (Some(_), Some(_)) => {
                return Err(serde::de::Error::custom(
                    "command must contain exactly one of `workspace` or `command`",
                ));
            }
            (None, Some(_)) => {
                return Err(serde::de::Error::custom("shell command must not be blank"));
            }
            (None, None) => {
                return Err(serde::de::Error::custom(
                    "command must contain either `workspace` or `command`",
                ));
            }
        };

        Ok(Self {
            name: raw.name,
            description: raw.description,
            keywords: raw.keywords,
            target,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkspaceDefinition {
    pub name: Option<String>,
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout_preset: Option<String>,
    pub color: Option<String>,
    pub layout: Option<LayoutNode>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LayoutNode {
    Pane {
        #[serde(default)]
        surfaces: Vec<SurfaceDefinition>,
    },
    Split {
        direction: String,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "one_share"
        )]
        ratio: Option<f64>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "every_share"
        )]
        ratios: Option<Vec<f64>>,
        #[serde(default)]
        children: Vec<LayoutNode>,
    },
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Given<T> {
    Sound(T),
    Unsound(serde::de::IgnoredAny),
}

impl<T> Given<T> {
    fn sound(self) -> Option<T> {
        match self {
            Self::Sound(value) => Some(value),
            Self::Unsound(_) => None,
        }
    }
}

pub fn number_or<'de, D>(deserializer: D, otherwise: f64) -> Result<f64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Given::deserialize(deserializer)?
        .sound()
        .unwrap_or(otherwise))
}

fn one_share<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Given::deserialize(deserializer)?.sound())
}

fn every_share<'de, D>(deserializer: D) -> Result<Option<Vec<f64>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let shares = Given::<Vec<Given<f64>>>::deserialize(deserializer)?.sound();
    Ok(shares.map(|shares| {
        shares
            .into_iter()
            .map(|share| share.sound().unwrap_or(0.0))
            .collect()
    }))
}

impl LayoutNode {
    pub fn adopt_surface_names(&mut self) {
        match self {
            LayoutNode::Pane { surfaces } => {
                surfaces.iter_mut().for_each(SurfaceDefinition::adopt_name)
            }
            LayoutNode::Split { children, .. } => children
                .iter_mut()
                .for_each(LayoutNode::adopt_surface_names),
        }
    }

    pub fn leaf_count(&self) -> usize {
        match self {
            LayoutNode::Pane { .. } => 1,
            LayoutNode::Split { children, .. } => children.iter().map(|c| c.leaf_count()).sum(),
        }
    }

    pub fn resolved_ratios(&self) -> Vec<f64> {
        match self {
            LayoutNode::Pane { .. } => vec![1.0],
            LayoutNode::Split {
                ratio,
                ratios,
                children,
                ..
            } => {
                let n = children.len().max(1);
                let raw = if let Some(rs) = ratios {
                    rs.clone()
                } else if let Some(r) = ratio {
                    if children.len() == 2 {
                        legacy_ratios(*r)
                    } else {
                        return vec![1.0 / n as f64; n];
                    }
                } else {
                    return vec![1.0 / n as f64; n];
                };
                sanitize_ratios(raw, n)
            }
        }
    }
}

pub const MAX_LAYOUT_LEAVES: usize = 32;

pub(crate) const MAX_SPLIT_CHILDREN: usize = 32;

pub(crate) const MAX_PANE_SURFACES: usize = 64;

const MIN_RATIO: f64 = 0.01;

const MIN_LEGACY_RATIO: f64 = 0.1;

fn legacy_ratios(ratio: f64) -> Vec<f64> {
    let ratio = if ratio.is_finite() {
        ratio.clamp(MIN_LEGACY_RATIO, 1.0 - MIN_LEGACY_RATIO)
    } else {
        0.5
    };
    vec![ratio, 1.0 - ratio]
}

fn sanitize_ratios(mut ratios: Vec<f64>, n: usize) -> Vec<f64> {
    if ratios.len() != n {
        return vec![1.0 / n as f64; n];
    }
    for r in ratios.iter_mut() {
        *r = if r.is_finite() {
            r.clamp(MIN_RATIO, 1.0)
        } else {
            MIN_RATIO
        };
    }
    let sum: f64 = ratios.iter().sum();
    if sum > 0.0 && (sum - 1.0).abs() > 1e-9 {
        for r in ratios.iter_mut() {
            *r /= sum;
        }
    }
    for r in ratios.iter_mut() {
        *r = r.clamp(MIN_RATIO, 1.0);
    }
    ratios
}

pub fn validate_layout(node: &mut LayoutNode) {
    let placeholder = default_layout_pane();
    let original = std::mem::replace(node, placeholder);
    let mut leaf_budget = MAX_LAYOUT_LEAVES;
    *node = sanitize_layout_node(original, &mut leaf_budget).unwrap_or_else(default_layout_pane);
}

fn sanitize_layout_node(node: LayoutNode, leaf_budget: &mut usize) -> Option<LayoutNode> {
    match node {
        LayoutNode::Pane { mut surfaces } => {
            if *leaf_budget == 0 {
                return None;
            }
            *leaf_budget -= 1;

            if surfaces.len() > MAX_PANE_SURFACES {
                tracing::warn!(
                    "pane has {} surfaces (cap {MAX_PANE_SURFACES}); truncating",
                    surfaces.len()
                );
                surfaces.truncate(MAX_PANE_SURFACES);
            }
            if surfaces.is_empty() {
                tracing::warn!("pane has no surfaces; adding a default surface");
                surfaces.push(SurfaceDefinition::default());
            }

            let mut focus_seen = false;
            for surface in &mut surfaces {
                if surface.focus == Some(true) {
                    if focus_seen {
                        tracing::warn!(
                            "pane has multiple focused surfaces; dropping extra focus flag"
                        );
                        surface.focus = None;
                    } else {
                        focus_seen = true;
                    }
                }
            }
            Some(LayoutNode::Pane { surfaces })
        }
        LayoutNode::Split {
            mut direction,
            ratio,
            ratios,
            children,
        } => {
            if direction != "horizontal" && direction != "vertical" {
                tracing::warn!("split direction `{direction}` is invalid; resetting to horizontal");
                direction = "horizontal".to_string();
            }

            if children.len() > MAX_SPLIT_CHILDREN {
                tracing::warn!(
                    "split has {} children (cap {MAX_SPLIT_CHILDREN}); truncating",
                    children.len()
                );
            }

            let mut kept = Vec::with_capacity(children.len().min(MAX_SPLIT_CHILDREN));
            for child in children.into_iter().take(MAX_SPLIT_CHILDREN) {
                if *leaf_budget == 0 {
                    break;
                }
                if let Some(child) = sanitize_layout_node(child, leaf_budget) {
                    kept.push(child);
                }
            }

            match kept.len() {
                0 => None,
                1 => {
                    tracing::warn!("split has one surviving child; collapsing split");
                    kept.pop()
                }
                n => {
                    let legacy = ratio.map(|value| legacy_ratios(value)[0]);
                    let normalized = match ratios {
                        Some(values) => Some(sanitize_ratios(values, n)),
                        None if n == 2 => legacy.map(legacy_ratios),
                        None => {
                            if legacy.is_some() {
                                tracing::warn!(
                                    "legacy ratio ignored on N-ary split ({n} children)"
                                );
                            }
                            None
                        }
                    };
                    Some(LayoutNode::Split {
                        direction,
                        ratio: if n == 2 { legacy } else { None },
                        ratios: normalized,
                        children: kept,
                    })
                }
            }
        }
    }
}

pub const TERMINAL_SURFACE: &str = "terminal";
pub const TERMINAL_UI: &str = "terminal";
pub const DOCUMENT_SURFACE: &str = "document";
pub const DOCUMENT_UI: &str = "document";

pub fn a_window_draws_the_document<'a>(
    interfaces: impl IntoIterator<Item = &'a str>,
    host: Option<&str>,
) -> bool {
    host.is_none()
        && interfaces
            .into_iter()
            .find(|ui| [DOCUMENT_UI, TERMINAL_UI].contains(ui))
            == Some(DOCUMENT_UI)
}
const DOCUMENT_BEFORE_TYPES: &str = "markdown";

fn current_surface_type<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    let written = Option::<String>::deserialize(deserializer)?;
    Ok(written.map(|name| {
        if name == DOCUMENT_BEFORE_TYPES {
            DOCUMENT_SURFACE.to_string()
        } else {
            name
        }
    }))
}

pub(crate) fn default_layout_pane() -> LayoutNode {
    LayoutNode::Pane {
        surfaces: vec![SurfaceDefinition::default()],
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SurfaceDefinition {
    #[serde(default, deserialize_with = "current_surface_type")]
    pub surface_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<serde_json::Map<String, serde_json::Value>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ui: Vec<String>,
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_name: Option<String>,
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub env: Option<HashMap<String, String>>,
    pub focus: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scrollback: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<super::SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session: Option<AgentSessionRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct TerminalExitPolicy {
    pub on_completion: bool,
    pub quick_exit_threshold_ms: u64,
}

impl Default for TerminalExitPolicy {
    fn default() -> Self {
        Self {
            on_completion: true,
            quick_exit_threshold_ms: 250,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentSessionRef {
    pub runtime: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

impl AgentSessionRef {
    pub fn continues_latest(&self) -> bool {
        self.id.is_empty()
    }
}

impl SurfaceDefinition {
    pub fn terminal_exit_policy(&self) -> Option<TerminalExitPolicy> {
        if !self.is_terminal() {
            return None;
        }
        let value = self.options.as_ref()?.get("exit")?;
        serde_json::from_value(value.clone()).ok()
    }

    pub fn adopt_name(&mut self) {
        let named = |name: &Option<String>| {
            name.as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_string)
        };
        if let Some(label) = named(&self.custom_name).or_else(|| named(&self.name)) {
            self.custom_name = Some(label);
        }
    }

    pub fn is_terminal(&self) -> bool {
        self.type_name() == TERMINAL_SURFACE
    }

    pub fn has_session(&self) -> bool {
        self.is_terminal()
            || self.type_name() == DOCUMENT_SURFACE
            || self.ui.iter().any(|shown| shown == TERMINAL_UI)
    }

    pub fn interfaces(&self) -> Vec<&str> {
        if !self.ui.is_empty() {
            return self.ui.iter().map(String::as_str).collect();
        }
        match self.type_name() {
            TERMINAL_SURFACE => vec![TERMINAL_UI],
            DOCUMENT_SURFACE => vec![DOCUMENT_UI, TERMINAL_UI],
            _ => Vec::new(),
        }
    }

    pub fn document_a_window_draws(&self) -> Option<&str> {
        self.path
            .as_deref()
            .filter(|_| a_window_draws_the_document(self.interfaces(), self.host.as_deref()))
    }

    pub fn type_name(&self) -> &str {
        self.surface_type.as_deref().unwrap_or(TERMINAL_SURFACE)
    }
}

impl Default for SurfaceDefinition {
    fn default() -> Self {
        Self {
            surface_type: Some(TERMINAL_SURFACE.to_string()),
            variant: None,
            options: None,
            ui: Vec::new(),
            name: None,
            custom_name: None,
            command: None,
            prompt: None,
            cwd: None,
            path: None,
            env: None,
            focus: None,
            scrollback: None,
            agent: None,
            font_size: None,
            session: None,
            agent_session: None,
            shell: None,
            host: None,
        }
    }
}
