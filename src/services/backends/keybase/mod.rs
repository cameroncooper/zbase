mod adapter;
mod history_progress;
mod notify_inventory;
mod paths;
mod rpc;
mod task_runtime;

pub use adapter::KeybaseBackend;

/// The catch-up reader's page loop, reachable by the feature's refusal tests.
#[cfg(test)]
pub(crate) use adapter::catch_up_span as catch_up_reader;
