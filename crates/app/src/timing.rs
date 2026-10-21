//! `LINUXXY_DEBUG_TIMING=1` gates the §14 timing lines (TASK-2.4.2); off, they cost one load.

use std::sync::OnceLock;

pub fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("LINUXXY_DEBUG_TIMING").as_deref() == Ok("1"))
}
