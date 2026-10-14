//! Time comes from a `Clock` so store logic never reads the wall clock itself and tests can step
//! it (TASK-1.1.2; PROJECT-PLAN §4.2).

use std::time::{SystemTime, UNIX_EPOCH};

/// Unix epoch milliseconds (PROJECT-PLAN §4.2).
pub trait Clock: Send {
    fn now_ms(&self) -> i64;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        // A clock before 1970 would panic the capture path; epoch 0 sorts the item oldest and the
        // next copy fixes it (TASK-1.1.2).
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64
    }
}
