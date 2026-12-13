use super::*;
use std::future::{pending, ready};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Notify;

fn reads() -> Vec<Request<usize>> {
    (0..3).map(|i| Request {
        id: format!("call-{i}"), resource: format!("source-{i}"),
        access: Access::IndependentRead, input: i,
    }).collect()
}

#[tokio::test]
async fn test_independent_later_read_completes_first_but_results_keep_order_and_ids() {
    let release = Notify::new();
    let count = AtomicUsize::new(0);
    let running = AtomicUsize::new(0);
    let peak = AtomicUsize::new(0);
    let run = execute(reads(), NonZeroUsize::new(2).unwrap(), |_, _| ready(true), pending(), |id, n| {
        let (release, count, running, peak) = (&release, &count, &running, &peak);
        async move {
            assert_eq!(id, format!("call-{n}"));
            peak.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            if n == 0 { release.notified().await; }
            let finished = count.fetch_add(1, Ordering::SeqCst);
            if n == 2 { release.notify_one(); }
            running.fetch_sub(1, Ordering::SeqCst);
            finished
        }
    });
    let results = tokio::time::timeout(std::time::Duration::from_secs(2), run).await.unwrap().unwrap();
    assert_eq!(peak.load(Ordering::SeqCst), 2);
    assert_eq!(results.iter().map(|r| (r.id.as_str(), r.output)).collect::<Vec<_>>(),
        vec![("call-0", 2), ("call-1", 0), ("call-2", 1)]);
}

#[tokio::test]
async fn test_stop_drops_running_read_and_leaves_queue_untouched() {
    let stop = Notify::new();
    let granted = AtomicUsize::new(0);
    let dispatched = AtomicUsize::new(0);
    let run = execute(reads(), NonZeroUsize::MIN, |_, _| {
        granted.fetch_add(1, Ordering::SeqCst);
        ready(true)
    }, stop.notified(), |_, _| {
        dispatched.fetch_add(1, Ordering::SeqCst);
        stop.notify_one();
        pending::<()>()
    });
    assert!(matches!(run.await, Err(BatchError::Cancelled)));
    assert_eq!(granted.load(Ordering::SeqCst), 1);
    assert_eq!(dispatched.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn test_stop_triggered_by_synchronous_completion_prevents_next_dispatch() {
    let stop = Notify::new();
    let issued = AtomicUsize::new(0);
    let result = execute(reads(), NonZeroUsize::MIN, |_, _| ready(true), stop.notified(), |_, _| {
        issued.fetch_add(1, Ordering::SeqCst);
        stop.notify_one();
        ready(())
    }).await;
    assert!(matches!(result, Err(BatchError::Cancelled)));
    assert_eq!(issued.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn test_revocation_at_either_boundary_blocks_delivery() {
    for check in [Check::Dispatch, Check::Deliver] {
        let issued = AtomicUsize::new(0);
        let result = execute(reads(), NonZeroUsize::MIN, |id, phase| {
            ready(id != "call-1" || phase != check)
        }, pending(), |_, n| {
            issued.fetch_add(1, Ordering::SeqCst);
            ready(n)
        }).await;
        assert!(matches!(result, Err(BatchError::Revoked)));
        assert_eq!(issued.load(Ordering::SeqCst), if check == Check::Dispatch { 1 } else { 3 });
    }
}

#[tokio::test]
async fn test_barrier_duplicate_id_or_resource_prevents_any_start() {
    let check = |items| execute(items, NonZeroUsize::MIN, |_, _| ready(true), pending(), |_, _: usize| async { panic!("no dispatch permitted") });
    for barrier in [Access::DependsOnResult, Access::PrivateInput, Access::Exclusive, Access::Approval, Access::Write] {
        let mut items = reads();
        items[2].access = barrier;
        assert!(matches!(check(items).await, Err(BatchError::Barrier)));
    }
    let mut jobs = reads();
    jobs[1].resource = "source-0".into();
    assert!(matches!(check(jobs).await, Err(BatchError::Conflict)));
    let mut jobs = reads();
    jobs[1].id = "call-2".into();
    assert!(matches!(check(jobs).await, Err(BatchError::Conflict)));
}
