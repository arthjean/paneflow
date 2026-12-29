mod actor;
mod failure;
mod frame;
mod vm;
mod widgets;

use std::cell::Cell;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use paneflow_plugin::protocol::{BlockCreate, Creator, Hello};
use paneflow_plugin::{Block, Context, Plugin};
use serde_json::Value;

pub const COMMAND: &str = "lua-plugin";

pub(crate) fn install_tui(
    lua: &mlua::Lua,
    paneflow: &mlua::Table,
    dark: Rc<Cell<bool>>,
) -> mlua::Result<()> {
    let tui = lua.create_table()?;
    frame::install(lua, &tui, dark)?;
    paneflow.set("tui", tui)
}

pub(crate) fn validated_source(root: &Path, file: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let validated = vm::validated(root, file)?;
    Ok((validated.root, validated.file))
}

pub fn run(args: impl IntoIterator<Item = std::ffi::OsString>) -> io::Result<()> {
    let mut args = args.into_iter();
    let mut root = None;
    let mut file = None;
    while let Some(flag) = args.next() {
        let value = args
            .next()
            .ok_or_else(|| io::Error::other("missing Lua plugin argument"))?;
        match flag.to_str() {
            Some("--root") => root = Some(PathBuf::from(value)),
            Some("--file") => file = Some(PathBuf::from(value)),
            _ => return Err(io::Error::other("unknown Lua plugin argument")),
        }
    }
    let root = root.ok_or_else(|| io::Error::other("missing configuration root"))?;
    let file = file.ok_or_else(|| io::Error::other("missing Lua plugin file"))?;
    run_file(&root, &file)
}

fn run_file(root: &Path, file: &Path) -> io::Result<()> {
    let source = vm::validated(root, file)?;
    paneflow_plugin::run_with_scoped_calls(LuaPlugin {
        source,
        creators: Vec::new(),
        settings: Value::Null,
    })
}

struct LuaPlugin {
    source: vm::Source,
    creators: Vec<Creator>,
    settings: Value,
}

impl Plugin for LuaPlugin {
    fn initialize(&mut self, hello: &Hello) -> Result<(), String> {
        self.settings = hello
            .settings
            .clone()
            .unwrap_or_else(|| serde_json::json!({}));
        self.creators = vm::Vm::load(self.source.clone(), &self.settings, None)?.creators()?;
        if self.creators.is_empty() {
            return Err("the Lua file did not declare a surface type".into());
        }
        Ok(())
    }

    fn creators(&self) -> Vec<Creator> {
        self.creators.clone()
    }

    fn create(
        &mut self,
        _: &Hello,
        block: BlockCreate,
        context: Context,
    ) -> Result<Arc<dyn Block>, String> {
        actor::Proxy::start(self.source.clone(), self.settings.clone(), block, context)
            .map(|block| Arc::new(block) as Arc<dyn Block>)
    }
}
