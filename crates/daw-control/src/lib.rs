//! Lets AI agents read and edit the open project through the Model Context Protocol (MCP).
//!
//! ```text
//! agent <- stdio -> bridge process <- local socket -> running app
//! ```
//!
//! - [`tools`] is the single definition of what agents can do: names, descriptions, arguments.
//! - [`bridge`] is the short-lived process an agent starts; it only forwards calls.
//! - [`server`] receives the calls inside the app and hands them to the UI thread.
//!
//! The app implements the commands; this crate knows nothing about how it does.

#[cfg_attr(not(unix), path = "unsupported/bridge.rs")]
pub mod bridge;
#[cfg(unix)]
mod endpoint;
pub mod limits;
pub mod params;
#[cfg_attr(not(unix), path = "unsupported/server.rs")]
pub mod server;
pub mod tools;
mod wire;

pub use tools::Command;
pub use wire::{ToolError, ToolResult};
