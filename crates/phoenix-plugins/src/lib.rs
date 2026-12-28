//! The plugins that come with Phoenix.
//!
//! Most are programs like any other plugin: `phoenix plugin <id>` speaks the protocol of `docs/plugins.md` on its
//! standard input and output. What must answer within a keystroke or a frame (`vim`, `log`) is a plain
//! library here, which the editor calls when the plugin that asks for it is on.
pub mod docker;
pub mod env;
pub mod http;
pub mod ignore;
pub mod json;
pub mod kit;
pub mod log;
pub mod text;
pub mod vim;

/// Runs one until Phoenix closes its input.
pub fn run(id: &str) -> anyhow::Result<()> {
    match id {
        "docker" => kit::run(docker::Docker::default()),
        "env" => kit::run(env::Env::default()),
        "http" => kit::run(http::Http::default()),
        "ignore" => kit::run(ignore::Ignore),
        "json" => kit::run(json::tools::Tools::default()),
        "text" => kit::run(text::Text),
        _ => anyhow::bail!("there is no plugin called {id}"),
    }
}
