pub fn name<R>(test: impl FnOnce() -> R) -> &'static str {
    let path = std::any::type_name_of_val(&test);
    path.strip_prefix(concat!(env!("CARGO_CRATE_NAME"), "::"))
        .unwrap_or(path)
}
