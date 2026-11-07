/// This file as `file!()` gives it in the trace.
pub(crate) const FILE: &str = file!();

/// Calls into `beta` twice in spans, once with a bare event.
#[tracing::instrument]
pub(crate) fn outer() {
    tracing::info!("start");
    super::beta::inner(1);
    super::beta::inner(2);
    super::beta::note();
    tracing::info!("done");
}
