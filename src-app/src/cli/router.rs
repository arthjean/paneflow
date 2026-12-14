use serde_json::Value;

use super::CliError;

pub(super) fn unknown_method(method: &str) -> CliError {
    CliError::runtime(format!("Method not found: {method} (method_not_found)"))
}

pub(super) struct Owners;

impl Owners {
    pub(super) fn from_environment() -> Result<Self, CliError> {
        Ok(Self)
    }

    pub(super) fn call(&self, method: &str, params: Value) -> Result<Value, CliError> {
        super::server::call(method, params)
    }
}

#[cfg(test)]
mod tests {
    use paneflow_api::{Catalog, Descriptor, Owner};

    fn catalog() -> Catalog {
        paneflow_api::catalog().expect("catalog")
    }

    #[test]
    fn every_host_control_method_is_declared_with_the_host_as_owner_or_fallback() {
        let catalog = catalog();
        for method in paneflow_host::control::CONTROL_METHODS {
            let descriptor = catalog
                .get(method)
                .unwrap_or_else(|| panic!("{method} has no descriptor"));
            let spec = descriptor.spec;
            assert!(
                spec.owner == Owner::Host || spec.fallback == Some(Owner::Host),
                "{method}"
            );
        }
        for method in paneflow_host::control::CONTROLLER_ONLY_METHODS {
            let spec = catalog.get(method).expect(method).spec;
            let expected = if paneflow_api::methods::WINDOW_ANSWERS_TOO.contains(method) {
                Owner::Worker
            } else {
                Owner::Window
            };
            assert_eq!(spec.owner, expected, "{method}");
            assert_eq!(spec.fallback, None, "{method}");
        }
    }

    #[test]
    fn every_worker_method_is_declared_with_the_worker_as_owner() {
        use paneflow_serve::protocol as worker;
        let catalog = catalog();
        for method in [
            worker::METHOD_WORKER_HELLO,
            worker::METHOD_WORKER_STATUS,
            worker::METHOD_WORKER_SHUTDOWN,
            worker::METHOD_AGENT_FOLLOW,
            worker::METHOD_AGENT_SNAPSHOT,
            worker::METHOD_AGENT_ACTIVITY_LOG,
            worker::METHOD_USAGE_SNAPSHOT,
            worker::METHOD_USAGE_REFRESH,
            worker::METHOD_USAGE_IMPORT,
        ] {
            let spec = catalog
                .get(method)
                .unwrap_or_else(|| panic!("{method} has no descriptor"))
                .spec;
            assert_eq!(spec.owner, Owner::Worker, "{method}");
        }
        assert!(
            catalog
                .get(worker::METHOD_AGENT_FOLLOW)
                .is_some_and(Descriptor::is_stream)
        );
    }
}
