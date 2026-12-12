//! Shared cancellation for every model, policy check and local dispatch.
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::EngineError;

pub(super) struct RunControl {
    flag: Arc<AtomicBool>,
}

impl RunControl {
    pub fn new(flag: Option<Arc<AtomicBool>>) -> Self {
        Self { flag: flag.unwrap_or_default() }
    }

    pub fn flag(&self) -> Arc<AtomicBool> {
        self.flag.clone()
    }

    pub fn check(&self) -> Result<(), EngineError> {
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
                tokio::select! {
                    biased;
                    result = &mut future => break result,
                    _ = async { tokio::time::sleep(Duration::from_millis(10)).await } => {
                        if self.check().is_err() {
                            if cooperative {
                                let _ = tokio::time::timeout(Duration::from_millis(50), future).await;
                            }
                            return Err(EngineError::Cancelled);
                        }
                    }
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
