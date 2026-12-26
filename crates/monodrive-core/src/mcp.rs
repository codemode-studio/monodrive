//! `monodrive mcp`: a Model Context Protocol server on stdin and stdout.
//! `server` speaks the protocol, `session` holds what a session's tools
//! share, `contract` holds the shapes every reply shares, and each module in
//! `tools` decodes a tool's arguments, calls one service and replies. What agents may rely on is in `docs/mcp.md`, and
//! `contract/v1.json` holds it so a test can tell a break from an addition.

//!
//! The Blood desktop speaks the protocol itself (`app/mcp.blood`), and asks a
//! `Session` only for the tools that haven't moved there.

mod contract;
mod reading;
#[cfg(feature = "rules")]
mod server;
mod session;
mod tools;

pub use contract::{Change, Code, Page, Profile, ToolError, code_of};
pub use reading::{Item, Listed, Part, Seen, Short};
#[cfg(feature = "rules")]
pub use server::{Server, serve_stdio};
pub use session::Session;
pub use tools::{TOOLS, Tool, local, local_one};

#[cfg(test)]
mod tests;
