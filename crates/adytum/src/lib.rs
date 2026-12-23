#![doc = include_str!("../../../README.md")]

mod cells;
mod driver;
pub mod egress;
mod error;
pub mod exec;
mod host;
mod model;
pub mod policy;
pub mod verify;

#[cfg(feature = "container")]
pub mod container;
#[cfg(feature = "doctor")]
pub mod doctor;
#[cfg(feature = "firecracker")]
pub mod firecracker;
#[cfg(feature = "lima")]
pub mod lima;
#[cfg(feature = "microsandbox")]
pub mod microsandbox;
#[cfg(feature = "openshell")]
pub mod openshell;
#[cfg(any(feature = "bubblewrap", feature = "microsandbox", feature = "firecracker"))]
mod process;
#[cfg(feature = "wsl")]
pub mod wsl;
#[cfg(feature = "bubblewrap")]
pub use process::bubblewrap;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub use cells::{home, Cells, Report, Unlisted};
pub use driver::*;
pub use error::{Error, Result};
pub use host::*;
pub use model::*;
