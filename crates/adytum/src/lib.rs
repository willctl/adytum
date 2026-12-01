#![doc = include_str!("../../../README.md")]

mod cells;
mod driver;
mod error;
pub mod exec;
mod host;
mod model;
pub mod policy;

#[cfg(feature = "container")]
pub mod container;
#[cfg(feature = "doctor")]
pub mod doctor;
#[cfg(feature = "lima")]
pub mod lima;
#[cfg(feature = "microsandbox")]
pub mod microsandbox;
#[cfg(feature = "openshell")]
pub mod openshell;
#[cfg(any(feature = "seatbelt", feature = "bubblewrap", feature = "microsandbox"))]
mod process;
#[cfg(feature = "bubblewrap")]
pub use process::bubblewrap;
#[cfg(feature = "seatbelt")]
pub use process::seatbelt;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub use cells::{home, Cells, Report, Unlisted};
pub use driver::*;
pub use error::{Error, Result};
pub use host::*;
pub use model::*;
