use std::path::Path;

use paneflow_api::methods::surface_type::{
    OpenFormat, OpenRank, SurfaceApi, SurfaceType, SurfaceVariant,
};
use paneflow_config::schema::{DOCUMENT_SURFACE, SurfaceDefinition};
use serde_json::{Map, Value, json};

use std::sync::Arc;

use super::{RunningSurface, Starting, SurfaceDriver};
use crate::registry::ServeError;

pub(super) struct Document;

impl SurfaceDriver for Document {
    fn describe(&self) -> SurfaceType {
        SurfaceType {
            name: DOCUMENT_SURFACE.into(),
            title: "Document".into(),
            description: "Shows a file.".into(),
            process: false,
            sandbox: false,
            features: Vec::new(),
            variants: vec![SurfaceVariant {
                name: "markdown".into(),
                variant: format!("{DOCUMENT_SURFACE}.markdown"),
                title: "Markdown".into(),
                description: "Shows a Markdown file and follows its changes.".into(),
                options_schema: Some(json!({
                    "type": "object",
                    "required": ["path"],
                    "properties": {
                        "path": {"type": "string", "description": "Absolute path of the file"}
                    },
                    "additionalProperties": false
                })),
                ui: vec!["document".into(), "terminal".into()],
                drag: Vec::new(),
                drop: Vec::new(),
                open: vec![OpenFormat {
                    types: vec!["text/markdown".into(), "md".into(), "markdown".into()],
                    rank: OpenRank::Default,
                    many: false,
                }],
            }],
            api: SurfaceApi::default(),
            ..SurfaceType::default()
        }
    }

    fn define(
        &self,
        _: &SurfaceVariant,
        options: Map<String, Value>,
    ) -> Result<SurfaceDefinition, ServeError> {
        let path = options.get("path").and_then(Value::as_str).unwrap_or("");
        if !Path::new(path).is_absolute() {
            return Err(ServeError::invalid_params(format!(
                "path must be absolute, not {path:?}"
            )));
        }
        if !Path::new(path).is_file() {
            return Err(ServeError::invalid_params(format!("{path} is not a file")));
        }
        Ok(SurfaceDefinition {
            surface_type: Some(DOCUMENT_SURFACE.into()),
            ui: vec!["document".into(), "terminal".into()],
            path: Some(path.to_string()),
            ..SurfaceDefinition::default()
        })
    }

    fn start(&self, starting: Starting) -> Result<Arc<dyn RunningSurface>, ServeError> {
        super::viewer::markdown(starting)
    }
}
