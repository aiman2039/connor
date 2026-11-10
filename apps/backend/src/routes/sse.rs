//! What every Server-Sent Events route of the server sends besides its own events.

use std::convert::Infallible;
use std::time::Duration;

use axum::response::sse::{Event, KeepAlive, Sse};
use futures_util::{Stream, StreamExt};

use super::RouteHelpers;

/// The comment each stream sends at once, so a client (and a proxy) sees the stream open.
pub(super) const SSE_OPEN_COMMENT: &str = "open";
/// How often a stream with no event sends a keep-alive comment.
pub(super) const SSE_KEEP_ALIVE: Duration = Duration::from_secs(15);

impl RouteHelpers {
    /// The SSE response of `events`: first an `open` comment, then the events, with a
    /// keep-alive comment every [`SSE_KEEP_ALIVE`] while no event comes.
    pub(super) fn sse(
        events: impl Stream<Item = Result<Event, Infallible>> + Send + 'static,
    ) -> Sse<impl Stream<Item = Result<Event, Infallible>> + Send + 'static> {
        let open = Event::default().comment(SSE_OPEN_COMMENT);
        let stream = futures_util::stream::once(std::future::ready(Ok(open))).chain(events);
        Sse::new(stream).keep_alive(KeepAlive::new().interval(SSE_KEEP_ALIVE))
    }
}
