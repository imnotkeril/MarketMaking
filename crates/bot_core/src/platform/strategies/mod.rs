//! Strategy plug-ins: one module each, listed in [`registry`].
//!
//! Plug-ins are deterministic event handlers; a test in `runtime::strategy`
//! scans this directory for clocks, randomness and I/O.

pub mod absorb;
pub mod brk;
pub mod cvd_div;
pub mod fbo;
pub mod grid;
pub mod mm;
pub mod mm_pro;
pub mod pairs;
pub mod probe;
pub mod registry;
