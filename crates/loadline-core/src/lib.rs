//! Control algorithms behind loadline.
//!
//! This crate does no I/O and has no dependencies. Time is passed in by the
//! caller, which makes every decision reproducible: the same windows always
//! produce the same limits. The `sim` module uses that to test the limiter
//! against overload, slow dependencies and cold starts without a network.

pub mod limiter;
pub mod pressure;
pub mod sim;
pub mod stats;
pub mod workers;

pub use limiter::{
    Action, Decision, Limiter, LimiterConfig, Phase, Priority, Profile, Snapshot, WindowSample, UNLIMITED,
};
pub use pressure::{Pressure, Signals, Targets};
