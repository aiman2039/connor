/// This file as `file!()` gives it in the trace.
pub(crate) const FILE: &str = file!();

#[tracing::instrument]
pub(crate) fn inner(n: u32) {
    tracing::info!("work");
}

/// An event without its own span: it lands in the caller's span.
pub(crate) fn note() {
    tracing::info!("note");
}
