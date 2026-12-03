use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use crate::{Error, Package, PackageManager, SERVICE, classify};

const ROOT_PATH: &str = "/org/freedesktop/PackageKit";
const ROOT_INTERFACE: &str = "org.freedesktop.PackageKit";
const TRANSACTION_INTERFACE: &str = "org.freedesktop.PackageKit.Transaction";
const FILTER_NONE: u64 = 1 << 1;
const FLAG_ONLY_TRUSTED: u64 = 1 << 1;
const INFO_INSTALLED: u32 = 1;
const UNKNOWN_PERCENTAGE: u32 = 101;
const PROGRESS_POLL: Duration = Duration::from_millis(250);

pub struct PackageKit {
    connection: Connection,
}

#[derive(Default)]
struct Outcome {
    packages: Vec<Package>,
    details: Vec<HashMap<String, OwnedValue>>,
}

fn bus_error(error: zbus::Error) -> Error {
    Error::Failed(format!("PackageKit: {error}"))
}

impl PackageKit {
    pub fn connect() -> Result<Self, Error> {
        let connection = Connection::system()
            .map_err(|error| Error::Unavailable(format!("no system bus: {error}")))?;
        let bus = zbus::blocking::fdo::DBusProxy::new(&connection)
            .map_err(|error| Error::Unavailable(format!("no system bus: {error}")))?;
        let running = bus
            .name_has_owner(
                SERVICE
                    .try_into()
                    .map_err(|error| Error::Failed(format!("{error}")))?,
            )
            .unwrap_or(false);
        let activatable = || {
            bus.list_activatable_names()
                .is_ok_and(|names| names.iter().any(|name| name.as_str() == SERVICE))
        };
        if !running && !activatable() {
            return Err(Error::Unavailable(format!(
                "{SERVICE} is not on the system bus"
            )));
        }
        Ok(Self { connection })
    }

    fn transaction(&self) -> Result<Proxy<'static>, Error> {
        let reply = self
            .connection
            .call_method(
                Some(SERVICE),
                ROOT_PATH,
                Some(ROOT_INTERFACE),
                "CreateTransaction",
                &(),
            )
            .map_err(bus_error)?;
        let path: OwnedObjectPath = reply.body().deserialize().map_err(bus_error)?;
        let proxy = zbus::blocking::proxy::Builder::<Proxy<'static>>::new(&self.connection)
            .destination(SERVICE)
            .and_then(|builder| builder.path(path))
            .and_then(|builder| builder.interface(TRANSACTION_INTERFACE))
            .map(|builder| builder.cache_properties(zbus::proxy::CacheProperties::No))
            .and_then(|builder| builder.build())
            .map_err(bus_error)?;
        let locale = std::env::var("LANG").unwrap_or_else(|_| "C".to_string());
        proxy
            .call_method(
                "SetHints",
                &(vec![
                    "interactive=true".to_string(),
                    "supports-plural-signals=true".to_string(),
                    format!("locale={locale}"),
                ]),
            )
            .map_err(bus_error)?;
        Ok(proxy)
    }

    fn run<B>(
        &self,
        method: &str,
        body: &B,
        cancel: Option<&AtomicBool>,
        progress: &mut dyn FnMut(u32),
    ) -> Result<Outcome, Error>
    where
        B: zbus::export::serde::ser::Serialize + zbus::zvariant::DynamicType,
    {
        let proxy = self.transaction()?;
        let signals = proxy.receive_all_signals().map_err(bus_error)?;
        proxy.call_method(method, body).map_err(bus_error)?;
        let done = AtomicBool::new(false);
        let (sender, receiver) = std::sync::mpsc::channel::<u32>();
        let watcher_proxy = proxy.clone();
        std::thread::scope(|scope| {
            let done = &done;
            let watcher = std::thread::Builder::new()
                .name("packagekit-progress".into())
                .spawn_scoped(scope, move || {
                    let mut cancelled = false;
                    let mut last = UNKNOWN_PERCENTAGE;
                    while !done.load(Ordering::SeqCst) {
                        if !cancelled && cancel.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
                            cancelled = true;
                            if let Err(error) = watcher_proxy.call_method("Cancel", &()) {
                                log::info!("packagekit: cannot cancel the transaction: {error}");
                            }
                        }
                        if let Ok(percentage) = watcher_proxy.get_property::<u32>("Percentage")
                            && percentage != last
                            && percentage <= 100
                        {
                            last = percentage;
                            let _ = sender.send(percentage);
                        }
                        std::thread::sleep(PROGRESS_POLL);
                    }
                });
            if let Err(error) = &watcher {
                log::info!("packagekit: no progress for this transaction: {error}");
            }
            let mut outcome = Outcome::default();
            let mut error: Option<(u32, String)> = None;
            let mut exit = 0u32;
            for message in signals {
                for percentage in receiver.try_iter() {
                    progress(percentage);
                }
                let header = message.header();
                let Some(member) = header.member().map(|member| member.as_str().to_string()) else {
                    continue;
                };
                let body = message.body();
                match member.as_str() {
                    "Package" => {
                        if let Ok((info, id, _summary)) =
                            body.deserialize::<(u32, String, String)>()
                            && let Some(package) = Package::from_id(&id, info == INFO_INSTALLED)
                        {
                            outcome.packages.push(package);
                        }
                    }
                    "Packages" => {
                        if let Ok(packages) = body.deserialize::<Vec<(u32, String, String)>>() {
                            outcome.packages.extend(packages.into_iter().filter_map(
                                |(info, id, _)| Package::from_id(&id, info == INFO_INSTALLED),
                            ));
                        }
                    }
                    "Details" => {
                        if let Ok(details) = body.deserialize::<HashMap<String, OwnedValue>>() {
                            outcome.details.push(details);
                        }
                    }
                    "ErrorCode" => {
                        if let Ok(code) = body.deserialize::<(u32, String)>() {
                            error.get_or_insert(code);
                        }
                    }
                    "Finished" => {
                        exit = body.deserialize::<(u32, u32)>().map_or(0, |(exit, _)| exit);
                        break;
                    }
                    "Destroy" => break,
                    _ => {}
                }
            }
            done.store(true, Ordering::SeqCst);
            for percentage in receiver.try_iter() {
                progress(percentage);
            }
            classify(exit, error).map(|()| outcome)
        })
    }
}

impl PackageManager for PackageKit {
    fn refresh(&self) -> Result<(), Error> {
        self.run("RefreshCache", &(false,), None, &mut |_| {})
            .map(|_| ())
    }

    fn resolve(&self, names: &[String]) -> Result<Vec<Package>, Error> {
        self.run("Resolve", &(FILTER_NONE, names.to_vec()), None, &mut |_| {})
            .map(|outcome| outcome.packages)
    }

    fn download_size(&self, package: &Package) -> Result<Option<u64>, Error> {
        let outcome = self.run(
            "GetDetails",
            &(vec![package.id.clone()],),
            None,
            &mut |_| {},
        )?;
        Ok(outcome.details.iter().find_map(|details| {
            ["download-size", "size"].iter().find_map(|key| {
                details
                    .get(*key)
                    .and_then(|value| u64::try_from(value).ok())
                    .filter(|size| *size > 0)
            })
        }))
    }

    fn install(
        &self,
        packages: &[Package],
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u32),
    ) -> Result<(), Error> {
        let ids: Vec<String> = packages.iter().map(|package| package.id.clone()).collect();
        self.run(
            "InstallPackages",
            &(FLAG_ONLY_TRUSTED, ids),
            Some(cancel),
            progress,
        )
        .map(|_| ())
    }

    fn remove(&self, packages: &[Package]) -> Result<(), Error> {
        let ids: Vec<String> = packages.iter().map(|package| package.id.clone()).collect();
        self.run(
            "RemovePackages",
            &(FLAG_ONLY_TRUSTED, ids, false, false),
            None,
            &mut |_| {},
        )
        .map(|_| ())
    }
}
