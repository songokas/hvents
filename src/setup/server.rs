//! The editor page and the requests it makes

use std::{fs, io::Read, path::PathBuf};

use anyhow::{Context as _, anyhow, bail};
use log::{debug, error, warn};
use serde::Deserialize;
use serde_json::{Value, json};
use tiny_http::{Header, Request, Response, Server};

use crate::{
    config::Config,
    load::{ConfigSource, Disk, Overlay},
    setup::{
        check::{Problem, Severity, check},
        files::{
            EditableFile, Part, editable_files, replace_section, section, set_start_with, settings,
            version, with_line_endings, write,
        },
        graph::graph,
    },
};

const API_VERSION: u32 = 1;
const MAX_BODY: usize = 1024 * 1024;
const TOKEN_HEADER: &str = "X-Hvents-Token";
/// Shown instead of messages that could quote settings such as passwords
const HIDDEN: &str = "the main configuration could not be loaded, see the terminal";

pub struct Context {
    pub config: PathBuf,
    pub page: PathBuf,
    pub token: String,
}

#[derive(Deserialize)]
struct StartWith {
    names: Vec<String>,
    version: String,
}

#[derive(Deserialize)]
struct Edit {
    file: usize,
    text: String,
    version: String,
    start_with: Option<StartWith>,
    #[serde(default)]
    force: bool,
}

type Answer = (u16, String);

fn failure(status: u16, message: impl ToString) -> Answer {
    (status, json!({ "error": message.to_string() }).to_string())
}

fn read(path: &std::path::Path) -> Result<String, Answer> {
    Disk.read(path).map_err(|e| failure(500, format!("{e:#}")))
}

fn main_settings(ctx: &Context) -> Result<Config, Answer> {
    settings(&read(&ctx.config)?).map_err(|e| {
        error!("{e:#}");
        failure(500, HIDDEN)
    })
}

fn problems(ctx: &Context, source: &dyn ConfigSource) -> Vec<Problem> {
    let found = check(&ctx.config, source);
    let outside_is_fine = source
        .read(&ctx.config)
        .is_ok_and(|text| settings(&text).is_ok());
    if outside_is_fine {
        return found;
    }
    found.iter().for_each(|p| error!("{}", p.message));
    vec![Problem::error(HIDDEN)]
}

fn has_errors(problems: &[Problem]) -> bool {
    problems.iter().any(|p| p.severity == Severity::Error)
}

/// The text of the events section, empty when there is none. `None` when it can
/// not be shown without other settings
fn main_events(content: &str) -> Option<&str> {
    match section(content, "events") {
        Some(range) => {
            let text = &content[range];
            match serde_yaml::from_str::<serde_yaml::Mapping>(text) {
                Ok(map) if map.len() != 1 => None,
                // broken text is shown so it can be fixed
                _ => Some(text),
            }
        }
        None => {
            let written_elsewhere = serde_yaml::from_str::<serde_yaml::Value>(content)
                .is_ok_and(|document| document.get("events").is_some());
            (!written_elsewhere).then_some("")
        }
    }
}

fn describe(ctx: &Context) -> Result<Value, Answer> {
    let config = main_settings(ctx)?;
    let files = editable_files(&ctx.config, &config);
    let graph = graph(&files, &Disk);
    let mut found = problems(ctx, &Disk);
    found.extend(graph.problems.clone());

    let mut described = Vec::new();
    for file in &files {
        let content = read(&file.path).unwrap_or_default();
        let mut read_only = file.read_only;
        let text = match file.part {
            Part::Whole => content.as_str(),
            Part::EventsSection => main_events(&content).unwrap_or_else(|| {
                read_only = true;
                found.push(Problem::warning(
                    "The events of the main file can not be edited, write them in an `events:` block",
                ));
                ""
            }),
        };
        described.push(json!({
            "id": file.id,
            "path": file.path.to_string_lossy(),
            "prefix": file.prefix,
            "read_only": read_only,
            "parsed": !graph.unparsed.contains(&file.id),
            "text": text,
            "version": version(&content),
        }));
    }

    Ok(json!({
        "api_version": API_VERSION,
        "files": described,
        "start_with": {
            "names": config.start_with,
            "version": version(&read(&ctx.config)?),
        },
        "events": graph.nodes,
        "links": graph.links,
        "problems": found,
    }))
}

/// The new content of every file the edit changes, the edited one first
fn candidate(ctx: &Context, edit: &Edit) -> Result<Vec<(PathBuf, String)>, Answer> {
    let files = editable_files(&ctx.config, &main_settings(ctx)?);
    let file: &EditableFile = files
        .get(edit.file)
        .filter(|f| !f.read_only)
        .ok_or_else(|| failure(404, "no such file"))?;
    let changed_on_disk = || failure(409, "the file was changed on disk, reload it");
    let refused = |e: anyhow::Error| {
        let problems = [Problem::error(format!("{e:#}"))];
        (422, json!({ "problems": problems }).to_string())
    };

    let content = read(&file.path)?;
    if version(&content) != edit.version {
        return Err(changed_on_disk());
    }
    let new = match file.part {
        Part::Whole => with_line_endings(&content, &edit.text),
        Part::EventsSection => {
            if main_events(&content).is_none() {
                return Err(failure(404, "no such file"));
            }
            replace_section(&content, "events", &edit.text).map_err(refused)?
        }
    };
    let mut changes = vec![(file.path.clone(), new)];

    if let Some(start_with) = &edit.start_with {
        let main = read(&ctx.config)?;
        if version(&main) != start_with.version {
            return Err(changed_on_disk());
        }
        let names = &start_with.names;
        match changes.iter_mut().find(|(path, _)| *path == ctx.config) {
            Some((_, new)) => *new = set_start_with(new, names).map_err(refused)?,
            None => changes.push((
                ctx.config.clone(),
                set_start_with(&main, names).map_err(refused)?,
            )),
        }
    }
    Ok(changes)
}

fn check_or_save(ctx: &Context, body: &str, save: bool) -> Result<Answer, Answer> {
    let edit: Edit = serde_json::from_str(body).map_err(|e| failure(400, e))?;
    let changes = candidate(ctx, &edit)?;
    let found = problems(ctx, &Overlay(changes.iter().cloned().collect()));
    let already_broken = has_errors(&problems(ctx, &Disk));
    let answer = json!({ "problems": found, "already_broken": already_broken }).to_string();

    if !save {
        return Ok((200, answer));
    }
    // errors spread over several files can only be fixed one at a time
    if has_errors(&found) && !(edit.force && already_broken) {
        return Ok((422, answer));
    }
    for (path, content) in &changes {
        write(path, content).map_err(|e| failure(500, format!("{e:#}")))?;
    }
    Ok((200, describe(ctx)?.to_string()))
}

pub fn handle(
    ctx: &Context,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: &str,
) -> (u16, String) {
    if method == "GET" && path == "/" {
        return match fs::read_to_string(&ctx.page) {
            Ok(page) => (200, page),
            Err(e) => failure(500, format!("Unable to read the page: {e}")),
        };
    }
    if token != Some(ctx.token.as_str()) {
        return failure(401, "open the link printed when setup mode started");
    }
    if body.len() > MAX_BODY {
        return failure(413, "too large");
    }
    match (method, path) {
        ("GET", "/api/config") => describe(ctx).map(|config| (200, config.to_string())),
        ("POST", "/api/check") => check_or_save(ctx, body, false),
        ("POST", "/api/save") => check_or_save(ctx, body, true),
        _ => Err(failure(404, "not found")),
    }
    .unwrap_or_else(|failed| failed)
}

fn respond(ctx: &Context, mut request: Request) {
    let method = request.method().to_string();
    let path = request.url().to_string();
    debug!("Request {method} {path}");

    let token = request
        .headers()
        .iter()
        .find(|h| h.field.equiv(TOKEN_HEADER))
        .map(|h| h.value.to_string());
    let mut body = Vec::new();
    let (status, answer) = match request
        .as_reader()
        .take(MAX_BODY as u64 + 1)
        .read_to_end(&mut body)
    {
        Ok(_) => handle(
            ctx,
            &method,
            &path,
            token.as_deref(),
            &String::from_utf8_lossy(&body),
        ),
        Err(e) => failure(400, e),
    };

    let content_type = if path == "/" && status == 200 {
        "text/html; charset=utf-8"
    } else {
        "application/json"
    };
    let mut response = Response::from_string(answer).with_status_code(status);
    for (name, value) in [
        ("Content-Type", content_type),
        ("Cache-Control", "no-store"),
        ("X-Content-Type-Options", "nosniff"),
        ("X-Frame-Options", "DENY"),
    ] {
        let header = Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("static header");
        response.add_header(header);
    }
    if let Err(e) = request.respond(response) {
        warn!("Http response failed {e}");
    }
}

fn token() -> anyhow::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| anyhow!("Unable to create a token {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Serves the editor until the process is stopped, no events are run
pub fn run(config: &std::path::Path, listen: &str, page: &std::path::Path) -> anyhow::Result<()> {
    if !page.is_file() {
        bail!(
            "Editor page {} not found, provide it with --page",
            page.to_string_lossy()
        );
    }
    let text = Disk.read(config)?;
    settings(&text).with_context(|| format!("Unable to load {}", config.to_string_lossy()))?;

    let server = Server::http(listen)
        .map_err(|e| anyhow!("Setup server failed to listen to {listen} {e}"))?;
    let ctx = Context {
        config: config.to_path_buf(),
        page: page.to_path_buf(),
        token: token()?,
    };
    let address = server.server_addr();
    if address
        .clone()
        .to_ip()
        .is_some_and(|a| !a.ip().is_loopback())
    {
        warn!("Listening on {address}, traffic including the access link is not encrypted");
    }
    println!(
        "Setup mode, no events are running. Open http://{address}/#{}",
        ctx.token
    );

    for request in server.incoming_requests() {
        respond(&ctx, request);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::{Value, json};
    use tempfile::TempDir;

    use super::*;

    const EVENTS: &str = "a: {forward: }\nb: {forward: }\n";

    struct Setup {
        dir: TempDir,
        ctx: Context,
    }

    impl Setup {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let events = dir.path().join("e.yaml");
            fs::write(&events, EVENTS).unwrap();
            fs::write(
                dir.path().join("main.yaml"),
                format!(
                    "event_files: [{}]\nstart_with: [a]\nmqtt: {{default: {{host: h, pass: hunter2}}}}\nevents:\n  m: {{forward: }}\n",
                    events.display()
                ),
            )
            .unwrap();
            let ctx = Context {
                config: dir.path().join("main.yaml"),
                page: dir.path().join("index.html"),
                token: "secret".into(),
            };
            Self { dir, ctx }
        }

        fn read(&self, name: &str) -> String {
            fs::read_to_string(self.dir.path().join(name)).unwrap()
        }

        fn request(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
            let body = if body.is_null() {
                String::new()
            } else {
                body.to_string()
            };
            let (status, text) = handle(&self.ctx, method, path, Some("secret"), &body);
            (
                status,
                serde_json::from_str(&text).unwrap_or(Value::String(text)),
            )
        }

        fn config(&self) -> Value {
            let (status, config) = self.request("GET", "/api/config", Value::Null);
            assert_eq!(status, 200, "{config}");
            config
        }

        fn edit(&self, id: usize, text: &str) -> Value {
            let version = self.config()["files"][id]["version"].clone();
            json!({ "file": id, "text": text, "version": version })
        }
    }

    #[test]
    fn needs_the_token() {
        let setup = Setup::new();
        for token in [None, Some("wrong"), Some("")] {
            for (method, path) in [("GET", "/api/config"), ("POST", "/api/save")] {
                let (status, _) = handle(&setup.ctx, method, path, token, "{}");
                assert_eq!(status, 401, "{token:?} {path}");
            }
        }
        fs::write(&setup.ctx.page, "<html>").unwrap();
        assert_eq!(
            handle(&setup.ctx, "GET", "/", None, ""),
            (200, "<html>".into())
        );
    }

    #[test]
    fn describes_the_configuration() {
        let setup = Setup::new();

        let config = setup.config();

        assert_eq!(config["api_version"], 1);
        assert_eq!(config["files"][0]["text"], "events:\n  m: {forward: }\n");
        assert_eq!(config["files"][1]["text"], EVENTS);
        assert_eq!(config["files"][1]["parsed"], true);
        assert_eq!(config["start_with"]["names"], json!(["a"]));
        assert_eq!(config["events"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn never_sends_other_sections() {
        let setup = Setup::new();
        let edit = setup.edit(1, EVENTS);
        assert!(!setup.config().to_string().contains("hunter2"));

        // broken outside of the editor, the message would quote the value
        fs::write(&setup.ctx.config, "mqtt: {default: hunter2}\nevents: {}\n").unwrap();
        for (method, path) in [("GET", "/api/config"), ("POST", "/api/check")] {
            let (_, answer) = setup.request(method, path, edit.clone());
            assert!(!answer.to_string().contains("hunter2"), "{answer}");
        }
    }

    #[test]
    fn save_writes_and_keeps_secrets() {
        let setup = Setup::new();
        let before = setup.read("main.yaml");

        let body = setup.edit(0, "events:\n  n: {print: stdout}\n");
        let (status, answer) = setup.request("POST", "/api/save", body);

        assert_eq!(status, 200, "{answer}");
        assert_eq!(
            setup.read("main.yaml"),
            before.replace("m: {forward: }", "n: {print: stdout}")
        );
        assert_eq!(
            answer["files"][0]["text"],
            "events:\n  n: {print: stdout}\n"
        );
    }

    #[test]
    fn save_refuses_a_broken_config() {
        let setup = Setup::new();

        let body = setup.edit(1, "a: {forward: , next_event: nope}\nb: {forward: }\n");
        let (status, answer) = setup.request("POST", "/api/save", body.clone());

        assert_eq!(status, 422, "{answer}");
        assert!(answer["problems"].to_string().contains("nope"), "{answer}");
        assert_eq!(setup.read("e.yaml"), EVENTS);
        let (status, answer) = setup.request("POST", "/api/check", body);
        assert_eq!((status, &answer["already_broken"]), (200, &json!(false)));
    }

    #[test]
    fn save_refuses_a_changed_file() {
        let setup = Setup::new();
        let body = setup.edit(1, EVENTS);
        fs::write(setup.dir.path().join("e.yaml"), "a: {forward: }\n").unwrap();

        let (status, _) = setup.request("POST", "/api/save", body);

        assert_eq!(status, 409);
        assert_eq!(setup.read("e.yaml"), "a: {forward: }\n");
    }

    #[test]
    fn force_only_when_already_broken() {
        let setup = Setup::new();
        let broken = "a: {forward: , next_event: nope}\n";
        let mut body = setup.edit(1, broken);
        body["force"] = json!(true);

        let (status, _) = setup.request("POST", "/api/save", body);
        assert_eq!(status, 422);

        fs::write(setup.dir.path().join("e.yaml"), broken).unwrap();
        let mut body = setup.edit(0, "events:\n  n: {forward: }\n");
        body["force"] = json!(true);
        let (status, answer) = setup.request("POST", "/api/save", body);
        assert_eq!(status, 200, "{answer}");
    }

    #[test]
    fn deleting_a_start_event_saves_both() {
        let setup = Setup::new();
        let mut body = setup.edit(1, "b: {forward: }\n");
        let (status, _) = setup.request("POST", "/api/save", body.clone());
        assert_eq!(status, 422);

        body["start_with"] = json!({
            "names": ["b"],
            "version": setup.config()["start_with"]["version"],
        });
        let (status, answer) = setup.request("POST", "/api/save", body);

        assert_eq!(status, 200, "{answer}");
        assert_eq!(setup.read("e.yaml"), "b: {forward: }\n");
        assert_eq!(answer["start_with"]["names"], json!(["b"]));
        assert!(setup.read("main.yaml").contains("pass: hunter2"));
    }

    #[test]
    fn every_event_can_be_removed() {
        let setup = Setup::new();
        for (id, text) in [(0, "events: {}\n"), (0, "events:\n")] {
            let body = setup.edit(id, text);
            let (status, answer) = setup.request("POST", "/api/save", body);
            assert_eq!(status, 200, "{text:?} {answer}");
        }
    }

    #[test]
    fn an_event_file_can_be_emptied() {
        let setup = Setup::new();
        for text in ["", "# nothing left\n"] {
            let mut body = setup.edit(1, text);
            body["start_with"] = json!({
                "names": [],
                "version": setup.config()["start_with"]["version"],
            });
            let (status, answer) = setup.request("POST", "/api/save", body);
            assert_eq!(status, 200, "{text:?} {answer}");
        }
    }

    #[test]
    fn a_main_section_with_a_syntax_error_can_be_fixed() {
        let setup = Setup::new();
        let broken = setup
            .read("main.yaml")
            .replace("m: {forward: }", "m:\n    forward:\n   bad: x");
        fs::write(&setup.ctx.config, broken).unwrap();

        let body = setup.edit(0, "events:\n  m: {forward: }\n");
        let (status, answer) = setup.request("POST", "/api/save", body);

        assert_eq!(status, 200, "{answer}");
        assert!(setup.read("main.yaml").contains("pass: hunter2"));
    }

    #[test]
    fn an_alias_to_a_setting_quotes_nothing() {
        let setup = Setup::new();
        let main = setup
            .read("main.yaml")
            .replace("pass: hunter2", "pass: &p hunter2");
        fs::write(&setup.ctx.config, main).unwrap();

        let body = setup.edit(0, "events:\n  m: {forward_data: *p}\n");
        let (_, answer) = setup.request("POST", "/api/check", body);

        assert!(!answer.to_string().contains("hunter2"), "{answer}");
    }

    #[test]
    fn a_broken_main_event_can_be_fixed() {
        let setup = Setup::new();
        let broken = setup
            .read("main.yaml")
            .replace("m: {forward: }", "m: {nope: }");
        fs::write(&setup.ctx.config, broken).unwrap();

        let body = setup.edit(0, "events:\n  m: {forward: }\n");
        let (status, answer) = setup.request("POST", "/api/save", body);

        assert_eq!(status, 200, "{answer}");
    }

    #[test]
    fn rejects_unknown_files_and_large_bodies() {
        let setup = Setup::new();
        let (status, _) = setup.request(
            "POST",
            "/api/save",
            json!({
                "file": 9, "text": "", "version": "",
            }),
        );
        assert_eq!(status, 404);
        let large = "x".repeat(MAX_BODY + 1);
        let (status, _) = handle(&setup.ctx, "POST", "/api/save", Some("secret"), &large);
        assert_eq!(status, 413);
        assert_eq!(setup.request("GET", "/api/other", Value::Null).0, 404);
    }
}
