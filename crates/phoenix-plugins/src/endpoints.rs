//! Endpoints: every route a project serves, whatever framework declares it. Found by how routes are written, so it
//! needs no build and also works on code that does not compile yet.
use crate::kit::{App, Plugin, count, ui};
use anyhow::Result;
use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;

#[derive(Default)]
pub struct Endpoints {
    found: Vec<Endpoint>,
    filter: String,
    looked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Endpoint {
    pub path: String,
    pub method: String,
    pub file: String,
    pub line: usize,
}

/// What to search the project for. Loose: `read` decides.
const SEARCH: &str = r#"(?i:\b(?:map)?(get|post|put|patch|delete|head|options|any|all|match|route|handle|handlefunc|api_route|websocket|rpc|path|re_path|resources?)\s*\(?\s*[("'`/<A-Z])|@\w*(Mapping|Get|Post|Put|Patch|Delete|Controller|Path)\b|^\s+/[\w{}/.-]*:\s*$|\.route\("#;

static CALL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?:^|[\s.@:>$])(?P<owner>[\w$]*)(?:\.|::|->)(?P<verb>[A-Za-z_]+)\(\s*(?:http\.Method(?P<go>\w+)\s*,\s*)?r?["'`](?P<path>(?:(?:GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS) )?/?[^"'`\s]*)["'`](?P<rest>[^\n]*)"#).unwrap());
static MAPPING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"@(?P<verb>Get|Post|Put|Patch|Delete|Request|All)(?:Mapping)?\(\s*(?:(?:value|path)\s*=\s*)?\{?\s*(?:["'`](?P<path>[^"'`]*)["'`])?"#).unwrap());
static RAILS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^\s*(?P<verb>get|post|put|patch|delete|resources?|match)\s+[:'"](?P<path>[\w/:.\-()*]+)"#).unwrap());
static DJANGO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^\s*(?:re_)?path\(\s*r?["'](?P<path>[^"']*)["']\s*,"#).unwrap());
static RPC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*rpc\s+(?P<path>\w+)\s*\(").unwrap());
static AXUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*,\s*(?:axum::routing::)?(get|post|put|patch|delete)\(").unwrap());
static OPENAPI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s{2,}(?P<path>/[\w{}/.\-]*):\s*$").unwrap());

/// The route a line declares, if it does.
pub fn read(file: &str, line: &str) -> Option<(String, String)> {
    let name = file.rsplit('/').next().unwrap_or(file).to_lowercase();
    let ending = name.rsplit_once('.').map_or("", |n| n.1);
    let text = line.trim_start();
    if text.starts_with("//") || text.starts_with('#') || text.starts_with('*') || name.contains("test") || name.contains("spec.") {
        return None;
    }
    let slash = |p: &str| if p.starts_with('/') { p.to_string() } else { format!("/{p}") };
    match ending {
        "proto" => return RPC.captures(line).map(|c| ("RPC".into(), c["path"].to_string())),
        "yaml" | "yml" if name.contains("api") || name.contains("swagger") => return OPENAPI.captures(line).map(|c| ("ANY".into(), c["path"].to_string())),
        "rb" if name == "routes.rb" => return RAILS.captures(line).map(|c| (if c["verb"].starts_with("resource") { "CRUD".into() } else if &c["verb"] == "match" { "ANY".into() } else { c["verb"].to_uppercase() }, slash(&c["path"]))),
        "py" if name == "urls.py" => return DJANGO.captures(line).map(|c| ("ANY".into(), slash(&c["path"]))),
        "java" | "kt" | "ts" if text.starts_with('@') => {
            let c = MAPPING.captures(line)?;
            let verb = c["verb"].to_uppercase();
            // A controller's own annotation is the start of paths, not a route.
            return (verb != "REQUEST" || line.contains("RequestMethod")).then(|| (if verb == "ALL" || verb == "REQUEST" { "ANY".into() } else { verb }, slash(c.name("path").map_or("", |p| p.as_str()))));
        }
        "go" | "js" | "ts" | "mjs" | "cjs" | "jsx" | "tsx" | "py" | "php" | "rs" | "kt" | "cs" | "ex" => {}
        _ => return None,
    }
    let c = CALL.captures(line)?;
    let (verb, path, rest) = (c["verb"].to_lowercase(), c["path"].to_string(), c.name("rest").map_or("", |r| r.as_str()));
    // Since Go 1.22 the method may stand in the pattern.
    let (inside, path) = match path.split_once(' ') { Some((m, p)) => (Some(m.to_string()), p.to_string()), None => (None, path) };
    let owner = c["owner"].to_lowercase();
    // `map.get("key")` reads the same; only paths that begin like paths are routes, and clients are not servers.
    if !path.starts_with('/') || ["http", "https", "client", "axios", "requests", "fetch", "session", "$http", "api", "httpx", "request", "httpclient", "cy", "agent"].contains(&owner.as_str()) && ending != "go" {
        return None;
    }
    if ending == "go" && ["client", "resp", "req"].contains(&owner.as_str()) {
        return None;
    }
    let method = match verb.as_str() {
        "get" | "post" | "put" | "patch" | "delete" | "head" | "options" => verb.to_uppercase(),
        "mapget" | "mappost" | "mapput" | "mappatch" | "mapdelete" => verb[3..].to_uppercase(),
        "websocket" => "WS".into(),
        "any" | "all" | "match" | "api_route" | "handle" | "handlefunc" | "method" | "methodfunc" => c.name("go").map_or("ANY".to_string(), |m| m.as_str().to_uppercase()),
        "route" => {
            let upper = rest.to_uppercase();
            if let Some(m) = AXUM.captures(rest) { m[1].to_uppercase() } else {
                ["POST", "PUT", "PATCH", "DELETE", "GET"].into_iter().filter(|m| upper.contains(&format!("'{m}'")) || upper.contains(&format!("\"{m}\""))).collect::<Vec<_>>().join(" ").split(' ').next().filter(|m| !m.is_empty()).unwrap_or("ANY").to_string()
            }
        }
        _ => return None,
    };
    Some((inside.unwrap_or(method), path))
}

impl Endpoints {
    fn look(&mut self, app: &mut App) -> Result<()> {
        let hits = app.search(SEARCH, 20_000)?;
        self.found = hits.into_iter().filter(|h| !h.0.contains("node_modules/") && !h.0.starts_with("vendor/")).filter_map(|(file, line, text)| read(&file, &text).map(|(method, path)| Endpoint { path, method, file, line })).collect();
        self.found.sort();
        self.found.dedup();
        self.looked = true;
        Ok(())
    }
}

impl Plugin for Endpoints {
    fn panel(&mut self, app: &mut App, _: &str) -> Result<Value> {
        if !self.looked {
            self.look(app)?;
        }
        if self.found.is_empty() {
            return Ok(ui::column(vec![ui::muted("No routes found. Go, Express, Fastify, NestJS, FastAPI, Flask, Django, Spring, Rails, Laravel, Axum, ASP.NET, gRPC and OpenAPI files are understood."), ui::button("Look again", "again", Value::Null)]));
        }
        let words: Vec<String> = self.filter.to_lowercase().split_whitespace().map(str::to_string).collect();
        let shown: Vec<&Endpoint> = self.found.iter().filter(|e| { let all = format!("{} {} {}", e.method, e.path, e.file).to_lowercase(); words.iter().all(|w| all.contains(w)) }).collect();
        let mut rows = vec![ui::input("filter", "Filter, then Enter: post orders", &self.filter), ui::muted(if words.is_empty() { count(self.found.len(), "endpoint") } else { format!("{} of {}", shown.len(), count(self.found.len(), "endpoint")) })];
        rows.extend(shown.into_iter().take(500).map(|e| {
            let tone = match e.method.as_str() { "GET" | "HEAD" => "good", "DELETE" => "bad", "POST" | "PUT" | "PATCH" => "waiting", _ => "" };
            ui::tone(ui::row(format!("{:<6} {}", e.method, e.path), format!("{}:{}", e.file.rsplit('/').next().unwrap_or(&e.file), e.line), "route", "open", json!([e.file, e.line])), tone)
        }));
        Ok(ui::column(rows))
    }

    fn action(&mut self, app: &mut App, name: &str, value: &Value) -> Result<()> {
        match name {
            "open" => return app.open(value[0].as_str().unwrap_or_default(), value[1].as_u64().map(|l| l as usize)),
            "filter" => self.filter = value.as_str().unwrap_or_default().to_string(),
            _ => self.look(app)?,
        }
        app.show(self, "endpoints")
    }

    fn event(&mut self, app: &mut App, _: &str, _: &str) -> Result<()> {
        if self.looked {
            let before = self.found.clone();
            self.look(app)?;
            if before != self.found { app.show(self, "endpoints")? }
        }
        Ok(())
    }

    fn command(&mut self, app: &mut App, _: &str, _: &Value) -> Result<()> {
        let title = "Go to endpoint";
        self.look(app)?;
        let items: Vec<(String, String)> = self.found.iter().map(|e| (format!("{} {}", e.method, e.path), format!("{}:{}", e.file, e.line))).collect();
        if items.is_empty() {
            app.say("No routes found in this project");
            return Ok(());
        }
        let Some(i) = app.pick(title, &items)? else { return Ok(()) };
        let e = self.found[i].clone();
        app.open(&e.file, Some(e.line))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_a_route_from_a_lookup() {
        let r = |file: &str, line: &str| read(file, line).map(|(m, p)| format!("{m} {p}")).unwrap_or_default();
        for (file, line, wanted) in [
            ("a.go", "\tr.GET(\"/orders/:id\", get)", "GET /orders/:id"),
            ("a.go", "\tmux.HandleFunc(\"POST /orders\", s.add)", "POST /orders"),
            ("a.go", "\thttp.Handle(\"/metrics\", h)", "ANY /metrics"),
            ("a.go", "\tr.Method(http.MethodPut, \"/x\", h)", "PUT /x"),
            ("a.go", "\tv := cache.Get(\"key\")", ""),
            ("app.js", "app.post('/login', (req, res) => {", "POST /login"),
            ("app.js", "const r = await axios.get('/api/users')", ""),
            ("x.controller.ts", "  @Get(':id')", "GET /:id"),
            ("x.controller.ts", "  @Post()", "POST /"),
            ("main.py", "@router.get(\"/items/{id}\")", "GET /items/{id}"),
            ("main.py", "@app.route('/save', methods=['POST'])", "POST /save"),
            ("shop/urls.py", "    path('cart/<int:id>/', views.cart),", "ANY /cart/<int:id>/"),
            ("A.java", "    @GetMapping(\"/owners\")", "GET /owners"),
            ("A.java", "@RequestMapping(\"/api\")", ""),
            ("config/routes.rb", "  resources :photos", "CRUD /photos"),
            ("web.php", "Route::get('/user', [U::class, 'show']);", "GET /user"),
            ("main.rs", "        .route(\"/health\", get(health))", "GET /health"),
            ("Program.cs", "app.MapPost(\"/todo\", async () => 1);", "POST /todo"),
            ("orders.proto", "  rpc GetOrder(GetOrderRequest) returns (Order);", "RPC GetOrder"),
            ("openapi.yaml", "  /pets/{id}:", "ANY /pets/{id}"),
            ("a_test.go", "\tr.GET(\"/orders\", get)", ""),
        ] {
            assert_eq!(r(file, line), wanted, "{file}: {line}");
        }
    }

    #[test]
    fn the_search_finds_all_that_can_be_read() {
        let search = Regex::new(SEARCH).unwrap();
        for line in ["\tr.GET(\"/orders/:id\", get)", "\tmux.HandleFunc(\"POST /orders\", s.add)", "  @Post()", "    path('cart/', v),", "  resources :photos", "  rpc GetOrder(X) returns (Y);", "  /pets/{id}:", "        .route(\"/health\", get(health))", "app.MapPost(\"/todo\", f);", "    @GetMapping(\"/owners\")"] {
            assert!(search.is_match(line), "{line}");
        }
    }
}
