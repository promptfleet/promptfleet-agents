//! Shared cancellation for every model, policy check and local dispatch.
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::EngineError;

pub(crate) struct RunControl {
    flag: Arc<AtomicBool>,
    start: std::time::Instant,
    timeout_ms: Option<u64>,
}

impl RunControl {
    pub fn new(flag: Option<Arc<AtomicBool>>, timeout_ms: Option<u64>) -> Self {
        Self { flag: flag.unwrap_or_default(), start: std::time::Instant::now(), timeout_ms }
    }

    fn elapsed_ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn remaining_ms(&self) -> Option<u64> {
        self.timeout_ms.map(|ms| ms.saturating_sub(self.elapsed_ms()))
    }

    pub fn flag(&self) -> Arc<AtomicBool> {
        self.flag.clone()
    }

    pub fn check(&self) -> Result<(), EngineError> {
        if self.timeout_ms.is_some_and(|ms| self.elapsed_ms() >= ms) {
            self.flag.store(true, Ordering::Release);
            return Err(EngineError::Timeout { elapsed_ms: self.elapsed_ms() });
        }
        if self.flag.load(Ordering::Acquire) {
            return Err(EngineError::Cancelled);
        }
        Ok(())
    }

    /// Keep the public shared flag observable even if the operation never wakes.
    /// Only a context-aware executor can need time to propagate Stop upstream.
    /// Ignore its result after cancellation. External effects need owner receipts.
    pub async fn wait<T>(
        &self,
        future: impl Future<Output = T>,
        cooperative: bool,
    ) -> Result<T, EngineError> {
        self.check()?;
        #[cfg(not(target_arch = "wasm32"))]
        let result = {
            use std::time::Duration;
            tokio::pin!(future);
            loop {
                let poll_ms = self.remaining_ms().unwrap_or(10).min(10);
                tokio::select! {
                    biased;
                    _ = tokio::time::sleep(Duration::from_millis(poll_ms)) => {
                        if let Err(error) = self.check() {
                            if cooperative && matches!(error, EngineError::Cancelled) {
                                let _ = tokio::time::timeout(Duration::from_millis(50), future).await;
                            }
                            return Err(error);
                        }
                    }
                    result = &mut future => break result,
                }
            }
        };
        #[cfg(target_arch = "wasm32")]
        let result = {
            let _ = cooperative;
            future.await
        };
        self.check()?;
        Ok(result)
    }
}
