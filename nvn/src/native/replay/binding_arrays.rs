//! Allocate persistent binding tables without a whole-table stack temporary.

pub(in crate::native) fn filled<T: Clone, const N: usize>(row: T) -> Box<[T; N]> {
    match vec![row; N].into_boxed_slice().try_into() {
        Ok(table) => table,
        Err(_) => unreachable!("binding table retains its allocated row count"),
    }
}

pub(super) fn report() {
    static REPORT: std::sync::Once = std::sync::Once::new();
    REPORT.call_once(|| {
        eprintln!(
            "nvn: persistent binding table owners queue_state_bytes={} executor_bytes={} image_state_bytes={}; queue handoffs swap existing allocations, lookahead snapshots retain independent values",
            std::mem::size_of::<super::queue_state::QueueState>(),
            std::mem::size_of::<super::Executor>(),
            std::mem::size_of::<super::images::Images>(),
        );
    });
}
