//! Bounded independent reads for native agent tools. The host classifies
//! access and binds each ID to the caller's authority and budget before use.
//! No tasks are spawned: dropping the parent also drops all local work.
use futures::{stream, FutureExt, StreamExt, TryStreamExt};
use std::collections::BTreeSet;
use std::future::Future;
use std::num::NonZeroUsize;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Access {
    IndependentRead,
    DependsOnResult,
    PrivateInput,
    Exclusive,
    Approval,
    Write,
}

/// IDs and resource keys must be generated or validated by the host.
pub struct Request<T> {
    pub id: String,
    pub resource: String,
    pub access: Access,
    pub input: T,
}

pub struct ResultItem<T> {
    pub id: String,
    pub output: T,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Check { Dispatch, Deliver }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BatchError { Invalid, Conflict, Barrier, Cancelled, Revoked }

/// Validate the whole group before polling any request. An interaction,
/// private input, shared resource or effect is a barrier. The caller must
/// resolve it outside the batch. Results are returned in request order.
///
/// The guard checks live authority immediately before starting each read
/// and again before releasing the ordered result. Set the cancellation
/// future when Stop, a pause, revocation or the deadline interrupts work.
/// The external service still owns any charges already incurred. Persist
/// the result under the caller's normal commit-time authorization check.
pub async fn execute<T, R, G, P, F, D>(
    requests: Vec<Request<T>>,
    limit: NonZeroUsize,
    allowed: G,
    interrupted: impl Future<Output = ()>,
    dispatch: F,
) -> Result<Vec<ResultItem<R>>, BatchError>
where
    G: Fn(String, Check) -> P,
    P: Future<Output = bool>,
    F: Fn(String, T) -> D,
    D: Future<Output = R>,
{
    if requests.is_empty() || requests.len() > 32 { return Err(BatchError::Invalid); }
    let mut ids = BTreeSet::new();
    let mut resources = BTreeSet::new();
    for req in &requests {
        if req.access != Access::IndependentRead { return Err(BatchError::Barrier); }
        if req.id.trim().is_empty() || req.resource.trim().is_empty() {
            return Err(BatchError::Invalid);
        }
        if !ids.insert(&req.id) || !resources.insert(&req.resource) {
            return Err(BatchError::Conflict);
        }
    }

    // A cached read can finish synchronously. A single poll of the stream
    // can then dispatch the next read before select! polls Stop again.
    let stop = interrupted.shared();
    let cancelled = || stop.clone().now_or_never().is_some();
    let run = async {
        let start = |(index, req): (usize, Request<T>)| {
            let (allowed, dispatch, cancelled) = (&allowed, &dispatch, &cancelled);
            async move {
                if cancelled() { return Err(BatchError::Cancelled); }
                if !allowed(req.id.clone(), Check::Dispatch).await { return Err(BatchError::Revoked); }
                if cancelled() { return Err(BatchError::Cancelled); }
                let output = dispatch(req.id.clone(), req.input).await;
                if cancelled() { return Err(BatchError::Cancelled); }
                Ok((index, ResultItem { id: req.id, output }))
            }
        };
        let mut results: Vec<_> = stream::iter(requests.into_iter().enumerate())
            .map(start)
            .buffer_unordered(limit.get().min(32))
            .try_collect().await?;
        results.sort_unstable_by_key(|item| item.0);
        let mut ordered = Vec::with_capacity(results.len());
        for (_, result) in results {
            if !allowed(result.id.clone(), Check::Deliver).await { return Err(BatchError::Revoked); }
            if cancelled() { return Err(BatchError::Cancelled); }
            ordered.push(result);
        }
        Ok(ordered)
    };
    tokio::select! {
        biased;
        _ = stop.clone() => Err(BatchError::Cancelled),
        result = run => result,
    }
}

#[cfg(test)]
mod tests;
