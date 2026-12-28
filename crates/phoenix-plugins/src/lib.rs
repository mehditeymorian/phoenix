//! The plugins that come with Phoenix.
//!
//! Most are programs like any other plugin: `phoenix plugin <id>` speaks the protocol of `docs/plugins.md` on its
//! standard input and output. What must answer within a keystroke or a frame (`vim`, `log`) is a plain
//! library here, which the editor calls when the plugin that asks for it is on.
pub mod deps;
pub mod docker;
pub mod endpoints;
pub mod env;
pub mod github;
pub mod http;
pub mod ignore;
pub mod json;
pub mod kit;
pub mod lint;
pub mod log;
pub mod overview;
pub mod review;
pub mod secrets;
pub mod sessions;
pub mod text;
pub mod vim;

/// Runs one until Phoenix closes its input.
pub fn run(id: &str) -> anyhow::Result<()> {
    match id {
        "deps" => kit::run(deps::Deps::default()),
        "endpoints" => kit::run(endpoints::Endpoints::default()),
        "github" => kit::run(github::GitHub::default()),
        "lint" => kit::run(lint::Lint::default()),
        "overview" => kit::run(overview::Overview::default()),
        "review" => kit::run(review::Review::default()),
        "secrets" => kit::run(secrets::Secrets::default()),
        "sessions" => kit::run(sessions::Sessions::default()),
        "docker" => kit::run(docker::Docker::default()),
        "env" => kit::run(env::Env::default()),
        "http" => kit::run(http::Http::default()),
        "ignore" => kit::run(ignore::Ignore),
        "json" => kit::run(json::tools::Tools::default()),
        "text" => kit::run(text::Text),
        _ => anyhow::bail!("there is no plugin called {id}"),
    }
}
