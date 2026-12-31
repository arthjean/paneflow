use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use paneflow_api::methods::surface_type::{DragItem, Dragged};
#[cfg(windows)]
use paneflow_wire::link::Link;
use serde_json::json;

use crate::terminal::file_drop::{ANSWER, DragOrigin, surface_result};

pub(super) const NO_CACHE: &str = "Paneflow could not find its cache folder.";

pub(in crate::terminal) struct Offered {
    #[cfg(windows)]
    pub(super) link: Link,
    pub(super) items: Vec<DragItem>,
    is_here: bool,
}

#[derive(Debug, PartialEq)]
pub(in crate::terminal) enum Announced {
    NotYet,
    Nothing,
    Refused(String),
    Item {
        path: PathBuf,
        is_a_folder: bool,
        is_here: bool,
    },
}

pub(in crate::terminal) struct Offer {
    pub(in crate::terminal) origin: DragOrigin,
    copies: Option<PathBuf>,
    answer: OnceLock<Result<Offered, String>>,
    #[cfg(windows)]
    pub(super) copied: OnceLock<Result<PathBuf, String>>,
}

impl Offer {
    pub(in crate::terminal) fn new(origin: DragOrigin) -> Arc<Self> {
        let copies = paneflow_home::cache_dir().map(|cache| {
            let own = uuid::Uuid::new_v4().to_string();
            cache.join("dragged").join(own)
        });
        Arc::new(Self {
            origin,
            copies,
            answer: OnceLock::new(),
            #[cfg(windows)]
            copied: OnceLock::new(),
        })
    }

    pub(in crate::terminal) fn offered(&self) -> &Result<Offered, String> {
        self.answer.get_or_init(|| self.ask())
    }

    fn ask(&self) -> Result<Offered, String> {
        let DragOrigin { route, surface, at } = &self.origin;
        let link = route.link().map_err(|error| error.to_string())?;
        let answer = link
            .call(
                "surface.call",
                json!({"surface_id": surface, "method": "drag", "args": {"at": at}}),
                ANSWER,
            )
            .map_err(|error| error.message)?;
        let Dragged { items } =
            serde_json::from_value(surface_result(answer)).map_err(|error| error.to_string())?;
        let is_here = link.endpoint().local_path().is_some();
        Ok(Offered {
            #[cfg(windows)]
            link,
            items,
            is_here,
        })
    }

    pub(in crate::terminal) fn announced(&self) -> Announced {
        let offered = match self.answer.get() {
            None => return Announced::NotYet,
            Some(Err(reason)) => return Announced::Refused(reason.clone()),
            Some(Ok(offered)) => offered,
        };
        let Some(item) = offered.items.first() else {
            return Announced::Nothing;
        };
        let own_path = item.path.as_ref().filter(|_| offered.is_here);
        let path = match own_path {
            Some(path) => Ok(PathBuf::from(path)),
            None => self.place_of_the_copy(item),
        };
        match path {
            Ok(path) => Announced::Item {
                path,
                is_a_folder: item.kind == "directory",
                is_here: own_path.is_some(),
            },
            Err(reason) => Announced::Refused(reason),
        }
    }

    fn place_of_the_copy(&self, item: &DragItem) -> Result<PathBuf, String> {
        let name = item.name.as_deref().unwrap_or_default();
        paneflow_files::check_name(name).map_err(|problem| problem.message)?;
        let folder = self.copies.as_ref().ok_or(NO_CACHE)?;
        Ok(folder.join(name))
    }
}
