//! Stops a run from another task while it waits for a model call or a tool.

use std::future::Future;
use std::sync::Arc;

use tokio::sync::watch;

/// A frontend's request to stop a run. Clones share one flag.
#[derive(Clone, Debug)]
pub struct RunCancel {
    flag: Arc<watch::Sender<bool>>,
}

impl Default for RunCancel {
    fn default() -> Self {
        Self {
            flag: Arc::new(watch::Sender::new(false)),
        }
    }
}

impl RunCancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.flag.send_replace(true);
    }

    /// Clears the flag for the next run of a thread that stays open.
    pub fn reset(&self) {
        self.flag.send_replace(false);
    }

    pub fn is_cancelled(&self) -> bool {
        *self.flag.borrow()
    }

    /// Returns once the run is cancelled, also when it already is.
    pub async fn cancelled(&self) {
        let mut flag = self.flag.subscribe();
        // Fails only when the sender is gone, and `self` holds it.
        let _ = flag.wait_for(|cancelled| *cancelled).await;
    }

    /// Runs `work` until it ends; `None` when the run is cancelled first. A cancel drops
    /// `work`, which stops an HTTP call and kills a command's process group
    /// (`crate::process`).
    pub async fn race<T>(cancel: Option<&Self>, work: impl Future<Output = T>) -> Option<T> {
        let Some(cancel) = cancel else {
            return Some(work.await);
        };
        tokio::select! {
            biased;
            () = cancel.cancelled() => None,
            output = work => Some(output),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn a_cancel_stops_the_work_and_a_reset_clears_the_flag() {
        let cancel = RunCancel::new();
        let stop = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            stop.cancel();
        });
        let slow = tokio::time::sleep(Duration::from_mins(1));
        assert_eq!(RunCancel::race(Some(&cancel), slow).await, None);
        assert!(cancel.is_cancelled());
        assert_eq!(RunCancel::race(Some(&cancel), async { 1 }).await, None);
        cancel.reset();
        assert_eq!(RunCancel::race(Some(&cancel), async { 1 }).await, Some(1));
        assert_eq!(RunCancel::race(None, async { 2 }).await, Some(2));
    }
}
