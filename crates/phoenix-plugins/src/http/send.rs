//! Sends one request with `curl`.
use super::Request;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Answer {
    pub status: u16,
    pub reason: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub seconds: f64,
}

impl Answer {
    pub fn took(&self) -> String {
        if self.seconds < 1. { format!("{:.0} ms", self.seconds * 1000.) } else { format!("{:.2} s", self.seconds) }
    }

    pub fn kind(&self) -> String {
        self.headers.iter().find(|h| h.0.eq_ignore_ascii_case("content-type")).map(|h| h.1.clone()).unwrap_or("unknown".into())
    }

    pub fn text(&self) -> Option<String> {
        std::str::from_utf8(&self.body).ok().filter(|t| !t.contains('\0')).map(str::to_string)
    }

    /// Text worth reading, and its language.
    pub fn pretty(&self) -> Option<(String, &'static str)> {
        let text = self.text()?;
        let kind = self.kind();
        if (kind.contains("json") || text.starts_with(['{', '['])) && let Ok(laid) = crate::json::format(&text, "  ") {
            return Some((laid, "json"));
        }
        Some((text, if kind.contains("html") { "html" } else if kind.contains("css") { "css" } else if kind.contains("javascript") { "js" } else if kind.contains("yaml") { "yaml" } else { "" }))
    }

    pub fn to_json(&self) -> Value {
        use base64::Engine as _;
        json!({ "status": self.status, "reason": self.reason, "headers": self.headers, "seconds": self.seconds, "body": base64::engine::general_purpose::STANDARD.encode(&self.body) })
    }

    pub fn from_json(v: &Value) -> Self {
        use base64::Engine as _;
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        Self {
            status: v["status"].as_u64().unwrap_or(0) as u16,
            reason: text(&v["reason"]),
            headers: v["headers"].as_array().into_iter().flatten().map(|h| (text(&h[0]), text(&h[1]))).collect(),
            seconds: v["seconds"].as_f64().unwrap_or(0.),
            body: base64::engine::general_purpose::STANDARD.decode(text(&v["body"])).unwrap_or_default(),
        }
    }
}

/// `pid` receives the process, so that it can be stopped.
pub fn send(r: &Request, pid: &Arc<AtomicU32>) -> Result<Answer> {
    let folder = std::env::temp_dir().join(format!("phoenix-http-{}-{}", std::process::id(), crate::text::now().as_nanos()));
    std::fs::create_dir_all(&folder)?;
    // Nobody else on this computer may read what is sent or received.
    #[cfg(unix)]
    std::fs::set_permissions(&folder, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    let result = exchange(r, &folder, pid);
    let _ = std::fs::remove_dir_all(&folder);
    result
}

fn exchange(r: &Request, folder: &std::path::Path, pid: &Arc<AtomicU32>) -> Result<Answer> {
    let quote = |t: &str| format!("\"{}\"", t.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n").replace('\r', "\\r"));
    let file = |name: &str| quote(&folder.join(name).to_string_lossy());
    // Read from standard input: arguments, and so tokens, would be visible to every process.
    let mut config = format!("url = {}\nsilent\nshow-error\nglobally-off\ncompressed\nmax-time = {}\ndump-header = {}\noutput = {}\nwrite-out = \"%{{http_code}} %{{time_total}}\"\n", quote(&r.address), r.seconds, file("head"), file("body")).replace("globally-off", "globoff");
    if r.method == "HEAD" { config += "head\n" } else { config += &format!("request = {}\n", quote(&r.method)) }
    if r.follow { config += "location\n" }
    for (name, value) in &r.headers {
        // curl drops a header without a value unless it ends in a semicolon.
        config += &format!("header = {}\n", quote(&if value.is_empty() { format!("{name};") } else { format!("{name}: {value}") }));
    }
    if !r.body.is_empty() {
        std::fs::write(folder.join("sent"), &r.body)?;
        config += &format!("data-binary = {}\n", quote(&format!("@{}", folder.join("sent").display())));
        if !r.headers.iter().any(|h| h.0.eq_ignore_ascii_case("content-type")) {
            // Otherwise curl would claim it is a form.
            config += "header = \"Content-Type:\"\n";
        }
    }
    // `-q` first: a personal .curlrc must not change what a request means.
    let mut child = Command::new("curl").args(["-q", "--config", "-"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().context("curl is not installed")?;
    pid.store(child.id(), Ordering::Relaxed);
    child.stdin.take().context("stdin")?.write_all(config.as_bytes())?;
    let out = child.wait_with_output()?;
    pid.store(0, Ordering::Relaxed);
    if !out.status.success() {
        let text = String::from_utf8_lossy(&out.stderr);
        let line = text.lines().last().unwrap_or("curl gave no reason");
        bail!("{}", line.split_once(") ").map_or(line, |l| l.1));
    }
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    let (status, seconds) = said.split_once(' ').unwrap_or(("0", "0"));
    let head = std::fs::read(folder.join("head")).unwrap_or_default();
    let head = String::from_utf8_lossy(&head).replace("\r\n", "\n");
    // After redirects there are several heads. The last one belongs to the body.
    let last = head.trim_end().rsplit("\n\n").next().unwrap_or_default();
    let mut lines = last.lines();
    let reason = lines.next().unwrap_or_default().splitn(3, ' ').nth(2).unwrap_or_default().to_string();
    let status = status.parse().unwrap_or(0);
    Ok(Answer {
        status,
        reason: if reason.is_empty() { words_for(status).into() } else { reason },
        headers: lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().into(), v.trim().into())).collect(),
        body: std::fs::read(folder.join("body")).unwrap_or_default(),
        seconds: seconds.trim().parse().unwrap_or(0.),
    })
}

/// HTTP/2 no longer sends these.
fn words_for(status: u16) -> &'static str {
    match status {
        200 => "OK", 201 => "Created", 202 => "Accepted", 204 => "No Content", 301 => "Moved Permanently", 302 => "Found", 304 => "Not Modified", 307 => "Temporary Redirect", 308 => "Permanent Redirect",
        400 => "Bad Request", 401 => "Unauthorized", 403 => "Forbidden", 404 => "Not Found", 405 => "Method Not Allowed", 409 => "Conflict", 410 => "Gone", 415 => "Unsupported Media Type", 422 => "Unprocessable Content", 429 => "Too Many Requests",
        500 => "Internal Server Error", 502 => "Bad Gateway", 503 => "Service Unavailable", 504 => "Gateway Timeout", _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read};

    #[test]
    fn a_real_exchange() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let seen = std::thread::spawn(move || {
            let mut all = Vec::new();
            for answer in ["HTTP/1.1 302 Found\r\nLocation: /two\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", "HTTP/1.1 201 Made\r\nContent-Type: application/json\r\nX-A: 1\r\nContent-Length: 7\r\nConnection: close\r\n\r\n{\"a\":1}"] {
                let (mut stream, _) = server.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let (mut head, mut length) = (String::new(), 0);
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if let Some(n) = line.to_lowercase().strip_prefix("content-length:") { length = n.trim().parse().unwrap() }
                    if line == "\r\n" { break }
                    head += &line;
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                stream.write_all(answer.as_bytes()).unwrap();
                all.push((head, String::from_utf8(body).unwrap()));
            }
            all
        });
        let request = Request { method: "PUT".into(), address: format!("http://127.0.0.1:{port}/one?q=[1]"), headers: vec![("X-Quote".into(), "a \"b\" \\c".into())], body: "line \"1\"\nline 2".into(), follow: true, seconds: 5, ..Default::default() };
        let answer = send(&request, &Default::default()).unwrap();
        assert_eq!((answer.status, answer.reason.as_str(), answer.text().as_deref()), (201, "Made", Some("{\"a\":1}")));
        assert_eq!(answer.headers[1], ("X-A".into(), "1".into()));
        assert_eq!(Answer::from_json(&answer.to_json()), answer);
        let seen = seen.join().unwrap();
        assert!(seen[0].0.starts_with("PUT /one?q=[1] ") && seen[0].0.contains("X-Quote: a \"b\" \\c\r\n") && !seen[0].0.contains("urlencoded"), "{}", seen[0].0);
        assert_eq!(seen[0].1, "line \"1\"\nline 2");
        let closed = Request { address: "http://127.0.0.1:1/".into(), method: "GET".into(), seconds: 5, ..Default::default() };
        assert!(send(&closed, &Default::default()).unwrap_err().to_string().starts_with("Failed to connect"));
    }
}
