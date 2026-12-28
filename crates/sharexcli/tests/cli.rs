//! Runs the built `sharexcli` in a temporary portable folder against a local KovaForge stand-in.
//!
//! Linux only: with no `secret-tool` on `PATH` the secrets go to the portable folder's `Secrets.dat`, so the tests
//! never touch a real keyring.
#![cfg(target_os = "linux")]

use serde_json::{Value, json};
use sharex_core::paths::AppPaths;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const TOKEN: &str = "kfd_test_token_0123456789";

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(name: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        std::fs::create_dir_all(root.join("empty")).expect("the folders");
        std::fs::create_dir_all(root.join("home")).expect("the home");
        // Match `current_exe().canonicalize()` when CARGO_TARGET_TMPDIR sits behind a symlink.
        let root = root.canonicalize().unwrap_or(root);
        place_binary(&root.join("sharexcli"));
        std::fs::write(root.join("Portable"), b"").expect("the marker");
        Self { root }
    }

    fn command(&self, program: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(program);
        command
            .args(args)
            .current_dir(&self.root)
            .env_clear()
            .env("PATH", self.root.join("empty"))
            .env("HOME", self.root.join("home"))
            .env("XDG_DOCUMENTS_DIR", self.root.join("home/Documents"));
        command
    }

    fn run_with(&self, args: &[&str], stdin: &[u8]) -> Run {
        let mut command = self.command(&self.root.join("sharexcli"), args);
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = spawn(&mut command);
        // A command that refuses its arguments may close stdin before it is written.
        let _ = child.stdin.take().expect("stdin").write_all(stdin);
        Run::from(child.wait_with_output().expect("sharexcli ends"))
    }

    fn run(&self, args: &[&str]) -> Run {
        self.run_with(args, b"")
    }

    /// The app's settings folder for this `HOME` and portable layout.
    fn settings(&self) -> PathBuf {
        AppPaths::app_settings_with_base(&[], Some(self.root.join("home/.local/share")), &self.root).personal_folder
    }

    fn installed_settings(&self) -> PathBuf {
        self.root.join("home/.local/share/sharex-canary")
    }

    fn file(&self, name: &str, data: &[u8]) -> String {
        std::fs::write(self.root.join(name), data).expect("the file");
        name.to_string()
    }

    /// A KovaForge instance for `server`, with the test token, that takes `.md` files.
    fn kovaforge(&self, server: &str) {
        self.run(&["instance", "add", "kovaforge"]).ok();
        let set = format!("serverUrl={server}");
        self.run_with(&["instance", "set", "kovaforge", "--set", &set, "--secret-stdin", "apiToken"], TOKEN.as_bytes())
            .ok();
        self.run(&["route", "set", "md", "kovaforge"]).ok();
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.root).ok();
    }
}

/// Starts a copy of the binary, waiting out "text file busy": a child another test just forked can still hold the
/// copy open for writing.
fn spawn(command: &mut Command) -> std::process::Child {
    for _ in 0..200 {
        match command.spawn() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => std::thread::sleep(Duration::from_millis(20)),
            child => return child.expect("sharexcli starts"),
        }
    }
    panic!("the copy of sharexcli stayed busy");
}

fn place_binary(at: &Path) {
    let built = Path::new(env!("CARGO_BIN_EXE_sharexcli"));
    if std::fs::hard_link(built, at).is_err() {
        std::fs::copy(built, at).expect("the binary is copied");
    }
}

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

impl From<Output> for Run {
    fn from(out: Output) -> Self {
        Self {
            code: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        }
    }
}

impl Run {
    #[track_caller]
    fn ok(self) -> Self {
        assert_eq!(self.code, 0, "stdout: {}\nstderr: {}", self.stdout, self.stderr);
        self
    }

    /// Exactly one JSON object on stdout.
    #[track_caller]
    fn json(&self) -> Value {
        assert_eq!(self.stdout.lines().count(), 1, "stdout: {}\nstderr: {}", self.stdout, self.stderr);
        serde_json::from_str(self.stdout.trim()).expect("stdout is JSON")
    }

    #[track_caller]
    fn fails(&self, exit: i32, code: &str) -> String {
        assert_eq!(self.code, exit, "stdout: {}\nstderr: {}", self.stdout, self.stderr);
        let out = self.json();
        assert_eq!(out["code"], code, "{out}");
        out["error"].as_str().expect("an error text").to_string()
    }

    #[track_caller]
    fn keeps_secret(&self, secret: &str) {
        assert!(!self.stdout.contains(secret), "stdout shows the secret: {}", self.stdout);
        assert!(!self.stderr.contains(secret), "stderr shows the secret: {}", self.stderr);
    }
}

struct Request {
    line: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> &str {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map_or("", |(_, v)| v)
    }
}

/// Answers every request with `status` and `body`, and reports each request.
fn server(status: u16, body: &str) -> (String, mpsc::Receiver<Request>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let address = format!("http://{}", listener.local_addr().expect("the address"));
    let body = body.to_string();
    let (sent, requests) = mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).expect("the request line");
            let mut headers = Vec::new();
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).expect("a header");
                let Some((name, value)) = header.trim_end().split_once(':') else { break };
                headers.push((name.to_string(), value.trim().to_string()));
            }
            let mut request = Request { line: line.trim_end().to_string(), headers, body: Vec::new() };
            let length = request.header("Content-Length").parse().unwrap_or(0);
            request.body = vec![0; length];
            reader.read_exact(&mut request.body).expect("the body");
            let reply = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            reader.get_mut().write_all(reply.as_bytes()).expect("the reply");
            sent.send(request).ok();
        }
    });
    (address, requests)
}

fn created(url: &str) -> String {
    json!({ "id": "abc", "url": url, "filename": "notes.md", "size": 8 }).to_string()
}

const LINK: &str = "https://kovaforge.org/docs/abc/notes.md";

fn received(requests: &mpsc::Receiver<Request>) -> Request {
    requests.recv_timeout(Duration::from_secs(10)).expect("a request reached the server")
}

#[test]
fn a_markdown_file_uploads_to_kovaforge() {
    let sandbox = Sandbox::new("success");
    let (address, requests) = server(201, &created(LINK));
    sandbox.kovaforge(&address);
    let file = sandbox.file("notes.md", b"# Notes\n");

    let run = sandbox.run(&["upload", &file, "--json"]).ok();
    let out = run.json();
    assert_eq!(out["url"], LINK);
    assert_eq!(out["filename"], "notes.md");
    assert_eq!(out["size"], 8);
    assert_eq!(out["type"], "text/markdown");
    assert_eq!(out["destination"], "KovaForge");
    run.keeps_secret(TOKEN);

    let request = received(&requests);
    assert_eq!(request.line, "POST /docs/api/upload?filename=notes.md HTTP/1.1");
    assert_eq!(request.header("Authorization"), format!("Bearer {TOKEN}"));
    assert_eq!(request.header("Content-Type"), "text/markdown");
    assert_eq!(request.body, b"# Notes\n");

    // Without --json, the bare link; --no-randomize changes nothing.
    let run = sandbox.run(&["upload", &file, "--no-randomize", "--quiet"]).ok();
    assert_eq!(run.stdout, format!("{LINK}\n"));
    assert_eq!(run.stderr, "");
    assert!(received(&requests).line.contains("filename=notes.md "));
}

#[test]
fn names_with_spaces_and_non_ascii_letters_are_encoded() {
    let sandbox = Sandbox::new("names");
    let (address, requests) = server(201, &created(LINK));
    sandbox.kovaforge(&address);
    let file = sandbox.file("za\u{17c}\u{f3}\u{142}\u{107} notes.md", b"x");

    let out = sandbox.run(&["upload", &file, "--json"]).ok().json();
    assert_eq!(out["filename"], file.as_str());
    assert!(received(&requests).line.contains("filename=za%C5%BC%C3%B3%C5%82%C4%87%20notes.md "));
}

#[test]
fn stdin_text_name_and_randomize() {
    let sandbox = Sandbox::new("stdin");
    let (address, requests) = server(201, &created(LINK));
    sandbox.kovaforge(&address);

    let out = sandbox.run_with(&["upload", "--pipe", "--name", "log.md", "--json"], b"from stdin").ok().json();
    assert_eq!((out["filename"].as_str(), out["size"].as_u64()), (Some("log.md"), Some(10)));
    assert_eq!(received(&requests).body, b"from stdin");

    let out = sandbox.run(&["upload", "--text", "hello", "--instance", "kovaforge", "--json"]).ok().json();
    assert_eq!((out["filename"].as_str(), out["type"].as_str()), (Some("text.txt"), Some("text/plain")));
    assert_eq!(received(&requests).body, b"hello");

    let out = sandbox.run_with(&["upload", "--pipe", "--instance", "kovaforge", "--json"], &[0, 1, 2]).ok().json();
    assert_eq!(out["filename"], "stdin.bin");
    received(&requests);

    let file = sandbox.file("secret-plan.md", b"x");
    let out = sandbox.run(&["upload", &file, "--randomize", "--json"]).ok().json();
    let name = out["filename"].as_str().expect("a name");
    assert!(name.ends_with(".md") && !name.contains("secret"), "{name}");
}

#[test]
fn server_errors_have_stable_codes_and_hide_the_token() {
    let echo = json!({ "error": format!("bad token {TOKEN} given") }).to_string();
    let cases: [(u16, &str, &str); 7] = [
        (401, "{\"error\":\"Unauthorized\"}", "auth_failed"),
        (413, "{\"error\":\"Too large\"}", "too_large"),
        (429, "{\"error\":\"Slow down\"}", "rate_limited"),
        (500, &echo, "upload_failed"),
        (401, &echo, "auth_failed"),
        (201, "this is not JSON", "upload_failed"),
        (201, "{\"url\":\"javascript:alert(1)\"}", "upload_failed"),
    ];
    for (index, (status, body, code)) in cases.into_iter().enumerate() {
        let sandbox = Sandbox::new(&format!("errors-{index}"));
        let (address, _requests) = server(status, body);
        sandbox.kovaforge(&address);
        let file = sandbox.file("notes.md", b"x");
        let run = sandbox.run(&["upload", &file, "--json"]);
        let message = run.fails(1, code);
        assert!(message.contains("KovaForge"), "{message}");
        run.keeps_secret(TOKEN);

        // Without --json the error is on stderr and stdout is empty.
        let run = sandbox.run(&["upload", &file]);
        assert_eq!((run.code, run.stdout.as_str()), (1, ""));
        run.keeps_secret(TOKEN);
    }
}

#[test]
fn a_server_that_never_answers_times_out() {
    let sandbox = Sandbox::new("timeout");
    // Bound and never accepted: the connection opens and no reply comes.
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    sandbox.kovaforge(&format!("http://{}", listener.local_addr().expect("the address")));
    let file = sandbox.file("notes.md", b"x");
    sandbox.run(&["upload", &file, "--timeout", "2", "--json"]).fails(1, "timeout");
}

#[test]
fn what_is_missing_is_not_configured() {
    let sandbox = Sandbox::new("unconfigured");
    let file = sandbox.file("notes.md", b"x");
    let run = sandbox.run(&["doctor", "--json"]);
    assert_eq!(run.code, 3, "{}", run.stdout);
    assert_eq!(run.json()["ok"], false);

    sandbox.run(&["upload", &file, "--instance", "nothing", "--json"]).fails(3, "not_configured");
    sandbox.run(&["instance", "add", "kovaforge"]).ok();
    sandbox.run(&["upload", &file, "--instance", "kovaforge", "--json"]).fails(3, "not_configured");

    let run = sandbox.run(&["doctor", "--json"]);
    assert_eq!(run.code, 3, "{}", run.stdout);
    let out = run.json();
    assert_eq!(out["instances"][0]["ready"], false);
    let fix = out["instances"][0]["fix"].as_str().expect("a fix");
    assert!(fix.starts_with("sharexcli instance set KovaForge --secret-stdin apiToken"), "{fix}");

    sandbox.run_with(&["instance", "set", "KovaForge", "--secret-stdin", "apiToken"], TOKEN.as_bytes()).ok();
    // The instance is ready and Markdown still has nowhere usable to go.
    let run = sandbox.run(&["doctor", "--json"]);
    assert_eq!(run.code, 3, "{}", run.stdout);
    let out = run.json();
    assert_eq!((out["ok"].as_bool(), out["markdown"]["ready"].as_bool()), (Some(false), Some(false)));
    assert_eq!(out["markdown"]["fix"], "sharexcli route set md KovaForge");
    sandbox.run(&["route", "set", "md", "kovaforge"]).ok();
    let run = sandbox.run(&["doctor", "--json"]).ok();
    assert_eq!(run.json()["instances"][0]["ready"], true);
    assert_eq!(run.json()["settingsFolder"], sandbox.settings().to_str().expect("a path"));
    run.keeps_secret(TOKEN);
    let routes = std::fs::read_to_string(sandbox.settings().join("FileTypeRoutes.json")).expect("the routes");
    assert!(!routes.contains(TOKEN), "the token is in the secret store only");

    for args in [["instance", "list", "--json"], ["route", "list", "--json"], ["providers", "list", "--json"]] {
        let run = sandbox.run(&args).ok();
        assert!(run.json().is_object());
        run.keeps_secret(TOKEN);
    }
}

#[test]
fn wrong_usage_exits_2_without_repeating_values() {
    let sandbox = Sandbox::new("usage");
    let file = sandbox.file("notes.md", b"x");
    sandbox.run(&["instance", "add", "kovaforge"]).ok();
    let secret_option = format!("--token={TOKEN}");
    let secret_setting = format!("apiToken={TOKEN}");
    let cases: Vec<Vec<&str>> = vec![
        vec!["upload", &file, "--jsn", "--json"],
        vec!["upload", &file, &secret_option, "--json"],
        vec!["upload", "--json"],
        vec!["upload", &file, "--text", "x", "--json"],
        vec!["upload", &file, "--name", "a/b", "--json"],
        vec!["instance", "list", "--apply", "--json"],
        vec!["instance", "set", "KovaForge", "--set", &secret_setting, "--json"],
        vec!["instance", "set", "KovaForge", "--secret-stdin", "apiToken", TOKEN, "--json"],
        vec!["instance", "set", "KovaForge", "--secret-stdin", "serverUrl", "--json"],
        vec!["instance", "set", "KovaForge", "--set", "nothing=1", "--json"],
        vec!["instance", "add", "no-such-uploader", "--json"],
        vec!["frobnicate", "--json"],
    ];
    for args in cases {
        let run = sandbox.run(&args);
        run.fails(2, "usage");
        run.keeps_secret(TOKEN);
    }
    // An empty secret is refused, and nothing was added by a refused `add`.
    sandbox.run_with(&["instance", "set", "KovaForge", "--secret-stdin", "apiToken", "--json"], b"\n").fails(2, "usage");
    sandbox.run(&["instance", "add", "uguu", "--set", "nothing=1", "--json"]).fails(2, "usage");
    let list = sandbox.run(&["instance", "list", "--json"]).ok().json();
    assert_eq!(list["instances"].as_array().map(Vec::len), Some(1));
}

#[test]
fn extension_instances_can_be_added_and_managed() {
    let sandbox = Sandbox::new("instances");
    let added = sandbox.run(&["instance", "add", "ext:com.getsharex.dest.uguu", "--json"]).ok().json();
    assert_eq!(added["uploader"], "ext:com.getsharex.dest.uguu");
    sandbox.run(&["instance", "add", "com.getsharex.dest.hastebin", "My paste"]).ok();
    sandbox.run(&["instance", "duplicate", "My paste", "Second paste"]).ok();
    sandbox.run(&["instance", "rename", "Second paste", "Other paste"]).ok();
    sandbox.run(&["route", "set", "md", "My paste"]).ok();
    let explain = sandbox.run(&["route", "explain", "a.md", "--json"]).ok().json();
    assert_eq!(explain["destination"], "My paste");
    let explain = sandbox.run(&["upload", "--text", "x", "--explain", "--instance", "Other paste", "--json"]).ok();
    assert_eq!(explain.json()["destination"], "Other paste");
    sandbox.run(&["route", "remove", "md"]).ok();
    sandbox.run(&["route", "remove", "md", "--json"]).fails(3, "not_configured");
    sandbox.run(&["instance", "remove", "Other paste"]).ok();
    let list = sandbox.run(&["instance", "list", "--json"]).ok().json();
    assert_eq!(list["instances"].as_array().map(Vec::len), Some(2));
}

#[test]
fn the_disable_upload_setting_is_kept() {
    let sandbox = Sandbox::new("disabled");
    let folder = sandbox.settings();
    std::fs::create_dir_all(&folder).expect("the folder");
    std::fs::write(folder.join("ApplicationConfig.json"), "{\"DisableUpload\": true}").expect("the settings");
    // Refused before the file is read: it does not exist.
    sandbox.run(&["upload", "missing.md", "--json"]).fails(1, "upload_disabled");
}

#[test]
fn a_copy_in_a_portable_install_uses_the_settings_of_the_app() {
    let sandbox = Sandbox::new("slots");
    let install = sandbox.root.join("opt");
    let app = install.join("slot_b/ShareX-linux/app");
    std::fs::create_dir_all(&app).expect("the slot");
    for (name, data) in [("sharex-launcher", "launcher"), ("slots.json", "{}"), ("Portable", "")] {
        std::fs::write(install.join(name), data).expect("the install");
    }
    place_binary(&app.join("sharexcli"));
    place_binary(&install.join("sharexcli"));
    let link = sandbox.root.join("link");
    std::os::unix::fs::symlink(app.join("sharexcli"), &link).expect("the link");
    let root_link = sandbox.root.join("root-link");
    std::os::unix::fs::symlink(install.join("sharexcli"), &root_link).expect("the link");

    for program in [app.join("sharexcli"), link, install.join("sharexcli"), root_link] {
        let mut command = sandbox.command(&program, &["doctor", "--json"]);
        // A launcher inherited from another ShareX is not this install's.
        command.env("SHAREX_LAUNCHER_PATH", "/opt/another/sharex-launcher");
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let run = Run::from(spawn(&mut command).wait_with_output().expect("sharexcli ends"));
        assert_eq!(
            run.json()["settingsFolder"],
            install.join("ShareX").to_str().expect("a path"),
            "{}",
            program.display()
        );
    }
}

#[test]
fn portable_uses_its_own_folder_and_sandbox_overrides_it() {
    let sandbox = Sandbox::new("same-folder");
    let portable = sandbox.root.join("ShareX");
    let installed = sandbox.installed_settings();
    let folder = |args: &[&str]| sandbox.run(args).json()["settingsFolder"].clone();

    assert_eq!(folder(&["doctor", "--json"]), portable.to_str().expect("a path"), "portable marker");
    assert!(!installed.exists(), "portable marker must not create installed settings folder");

    let sandbox_dir = folder(&["doctor", "--sandbox", "--json"]);
    assert!(
        sandbox_dir.as_str().is_some_and(|p| p.contains("sharex-canary-sandbox-")),
        "expected sandbox folder, got {sandbox_dir}"
    );
    assert!(!portable.exists(), "--sandbox must not create portable folder");
    assert!(!installed.exists(), "--sandbox must not create installed folder");

    std::fs::remove_file(sandbox.root.join("Portable")).expect("the marker");
    assert_eq!(folder(&["doctor", "--portable", "--json"]), portable.to_str().expect("a path"), "--portable");
    assert_eq!(folder(&["doctor", "--json"]), installed.to_str().expect("a path"), "normal layout");
}

#[test]
fn what_the_app_saved_is_listed_and_the_sandbox_sees_none_of_it() {
    let sandbox = Sandbox::new("app-files");
    sandbox.kovaforge("http://127.0.0.1:9");
    let portable = sandbox.root.join("ShareX");
    assert!(portable.join("FileTypeRoutes.json").exists(), "portable writes beside the program");
    assert!(
        !sandbox.installed_settings().join("FileTypeRoutes.json").exists(),
        "portable must not write to the installed settings folder"
    );

    let list = sandbox.run(&["instance", "list", "--json"]).ok().json();
    assert_eq!(list["instances"].as_array().map(Vec::len), Some(1));
    let list = sandbox.run(&["instance", "list", "--sandbox", "--json"]).ok().json();
    assert_eq!(list["instances"].as_array().map(Vec::len), Some(0));
}

#[test]
fn help_and_version() {
    let sandbox = Sandbox::new("help");
    assert!(sandbox.run(&["--help"]).ok().stdout.contains("sharexcli upload <file>"));
    assert_eq!(sandbox.run(&["--version"]).ok().stdout, format!("sharexcli {}\n", env!("CARGO_PKG_VERSION")));
    assert_eq!(sandbox.run(&[]).code, 2);
}

#[test]
fn a_missing_option_value_uploads_nothing() {
    let sandbox = Sandbox::new("values");
    let (address, requests) = server(201, &created(LINK));
    sandbox.kovaforge(&address);
    let file = sandbox.file("notes.md", b"x");
    let cases: [&[&str]; 4] = [
        &["upload", "--text", "--json"],
        &["upload", &file, "--name", "--typo", "--json"],
        &["upload", &file, "--instance", "--json"],
        &["upload", &file, "--json", "--timeout"],
    ];
    for args in cases {
        sandbox.run(args).fails(2, "usage");
    }
    assert!(requests.try_recv().is_err(), "nothing was sent");

    sandbox.run(&["upload", "--text=--json", "--instance", "kovaforge", "--json"]).ok();
    assert_eq!(received(&requests).body, b"--json");
}

#[test]
fn a_link_that_holds_a_credential_is_not_printed() {
    let encoded = TOKEN.replace('_', "%5F");
    for (index, pasted) in [TOKEN, encoded.as_str()].into_iter().enumerate() {
        let sandbox = Sandbox::new(&format!("leak-{index}"));
        // Hastebin builds the link from whatever paste id the server answers with.
        let (address, _requests) = server(200, &json!({ "key": pasted }).to_string());
        sandbox.run(&["instance", "add", "com.getsharex.dest.hastebin", "Paste"]).ok();
        let set = format!("customDomain={address}");
        sandbox.run_with(&["instance", "set", "Paste", "--set", &set, "--secret-stdin", "apiKey"], TOKEN.as_bytes()).ok();
        for args in [["upload", "--text", "x", "--instance", "Paste"].as_slice(), &["upload", "--text", "x", "--instance", "Paste", "--json"]] {
            let run = sandbox.run(args);
            assert_eq!(run.code, 1, "{}", run.stderr);
            run.keeps_secret(TOKEN);
            run.keeps_secret(&encoded);
        }
        sandbox.run(&["upload", "--text", "x", "--instance", "Paste", "--json"]).fails(1, "secret_in_link");
    }
}

// A failed `set` of an existing instance is a unit test in `agent.rs`: only there the write alone can be made to fail.
#[test]
fn a_failed_add_leaves_no_secret_behind() {
    // A failed `add` leaves no entry behind: the store is absent, or encrypts an empty map (`{}`).
    let fresh = Sandbox::new("rollback-add");
    let folder = fresh.settings();
    std::fs::create_dir_all(folder.join("FileTypeRoutes.json")).expect("in the way");
    let run = fresh.run_with(&["instance", "add", "com.getsharex.dest.hastebin", "--secret-stdin", "apiKey"], TOKEN.as_bytes());
    // Failed at the route file, after the secret was written: not refused for its arguments.
    assert_eq!(run.code, 1, "{}", run.stderr);
    if let Ok(stored) = std::fs::read(folder.join("Secrets.dat")) {
        let envelope: Value = serde_json::from_slice(&stored).expect("the envelope");
        assert_eq!(envelope["ciphertext"].as_str().map(str::len), Some(4), "an entry was left behind");
    }
}
