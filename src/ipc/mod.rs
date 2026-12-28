//! jff's socket, for `jff msg` and for programs. `request` says what can be asked.

mod client;
pub mod events;
pub mod groups;
mod lists;
mod parse;
mod request;
mod run;
mod server;

pub use client::*;
pub use lists::*;
pub use parse::*;
pub use request::*;
pub(crate) use run::*;
pub use server::*;
