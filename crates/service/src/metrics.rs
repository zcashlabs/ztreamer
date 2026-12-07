//! The metrics of the wallet service.
//!
//! Each metric name and its help text is a constant in this file, and [`DESCRIBE`] gives the help
//! text to the recorder once. Other modules record only through the types of this file.

use std::sync::LazyLock;

use metrics::{Counter, counter, describe_counter};

const WORK_REJECTED: &str = "ztreamer.service.work.rejected";
const WORK_REJECTED_HELP: &str =
    "Requests rejected by work admission because the concurrency limit was full.";

/// Gives the help text of each metric to the recorder. Each constructor of handles forces it.
static DESCRIBE: LazyLock<()> = LazyLock::new(|| {
    describe_counter!(WORK_REJECTED, WORK_REJECTED_HELP);
});

/// The metric handle of one [`WorkLimit`](crate::compact::work_limit::WorkLimit).
#[derive(Clone, Debug)]
pub(crate) struct WorkLimitMetrics {
    rejected: Counter,
}

impl WorkLimitMetrics {
    /// Takes the handle for work class `class`.
    pub(crate) fn new(class: &'static str) -> Self {
        LazyLock::force(&DESCRIBE);
        Self { rejected: counter!(WORK_REJECTED, "class" => class) }
    }

    /// Counts one rejected request.
    pub(crate) fn rejected(&self) {
        self.rejected.increment(1);
    }
}
