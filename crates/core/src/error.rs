//! The D-Bus error namespace every `App1` failure uses (TASK-0.1.4;
//! `VERSION-v1.0-MVP-PLAN.md §6.2`).

/// A failure crossing the bus is `io.github.smlblr.Linuxxy.Error.<Name>`; the first named variant
/// arrives in M1. The `ZBus` passthrough is what the derive requires.
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "io.github.smlblr.Linuxxy.Error")]
pub enum Error {
    #[zbus(error)]
    ZBus(zbus::Error),
}
