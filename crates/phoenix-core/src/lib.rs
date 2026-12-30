//! Phoenix's engine. Everything here runs without a window, so the same code serves the app, the
//! command line and the MCP server that agents talk to.

pub mod acp;
pub mod check;
pub mod dap;
pub mod fuzzy;
pub mod git;
pub mod history;
pub mod index;
pub mod lsp;
pub mod mcp;
pub mod merge;
pub mod pack;
pub mod paths;
pub mod plugin;
pub mod profile;
pub mod progress;
pub mod resolve;
pub mod rewrite;
pub mod rpc;
pub mod run;
pub mod secrets;
pub mod suggest;
pub mod syntax;
pub mod tools;
pub mod undo;
pub mod update;
pub mod usage;
pub mod vcs;
