use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

const EXE: &str = env!("CARGO_BIN_EXE_brave-agent");

fn browser_path() -> Option<&'static str> {
    ["/opt/brave-bin/brave", "/opt/brave.com/brave/brave"]
        .into_iter()
        .find(|path| Path::new(path).is_file())
}

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Profile {
    _brave: Process,
    _directory: TempDir,
    port: u16,
}

impl Profile {
    fn start() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let brave = Process(
            Command::new(browser_path().unwrap())
                .args([
                    if std::env::var_os("BRAVE_TEST_X11").is_some() {
                        "--ozone-platform=x11"
                    } else {
                        "--headless"
                    },
                    "--disable-gpu",
                    "--remote-debugging-port=0",
                    "--disable-extensions",
                    "--disable-sync",
                    "--disable-default-apps",
                    "--disable-background-networking",
                    "--disable-component-update",
                    "--no-first-run",
                    "--no-default-browser-check",
                    "--window-size=1280,900",
                ])
                .arg(format!("--user-data-dir={}", directory.path().display()))
                .arg("about:blank")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let before = Instant::now();
        loop {
            if let Ok(txt) = fs::read_to_string(directory.path().join("DevToolsActivePort"))
                && let Some(port) = txt.lines().next().and_then(|s| s.parse().ok())
            {
                return Self {
                    _brave: brave,
                    _directory: directory,
                    port,
                };
            }
            assert!(before.elapsed().as_secs() < 10, "Brave failed to start");
            thread::sleep(Duration::from_millis(40));
        }
    }
}

struct Mcp {
    child: Process,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    id: u64,
}

impl Mcp {
    fn connect(port: u16) -> Self {
        Self::connect_at(port, None)
    }

    fn connect_at(port: u16, runtime: Option<&Path>) -> Self {
        let mut command = Command::new(EXE);
        if let Some(path) = runtime {
            command.env("XDG_RUNTIME_DIR", path);
        }
        let mut child = Process(
            command
                .args(["--port", &port.to_string(), "mcp"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let mut client = Self {
            input: child.0.stdin.take().unwrap(),
            output: BufReader::new(child.0.stdout.take().unwrap()),
            child,
            id: 0,
        };
        let info = client.request("initialize", json!({
            "protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}
        }));
        assert_eq!(info["serverInfo"]["name"], "brave_browser");
        assert!(
            info["instructions"]
                .as_str()
                .unwrap()
                .contains("in the browser")
        );
        writeln!(
            client.input,
            "{}",
            json!({"jsonrpc":"2.0","method":"notifications/initialized"})
        )
        .unwrap();
        client
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        writeln!(
            self.input,
            "{}",
            json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params})
        )
        .unwrap();
        loop {
            let mut line = String::new();
            assert_ne!(
                self.output.read_line(&mut line).unwrap(),
                0,
                "MCP server exited {:?}",
                self.child.0.try_wait()
            );
            let mut msg: Value = serde_json::from_str(&line).unwrap();
            if msg["id"] == self.id {
                assert!(msg["error"].is_null(), "Protocol error: {}", msg["error"]);
                return msg["result"].take();
            }
        }
    }

    fn raw_tool(&mut self, name: &str, args: Value) -> Value {
        self.request("tools/call", json!({"name":name,"arguments":args}))
    }

    fn raw_run(&mut self, name: &str, args: Value) -> String {
        let result = self.raw_tool(name, args);
        assert_ne!(
            result["isError"], true,
            "{name} failed with {}",
            result["content"][0]["text"]
        );
        result["content"][0]["text"].as_str().unwrap().to_owned()
    }

    fn tool(&mut self, op: &str, mut args: Value) -> Value {
        let tool_name = match op {
            "status" | "tabs" | "snapshot" | "wait" | "screenshot" => "inspect",
            _ => "act",
        };
        args.as_object_mut().unwrap().insert("op".into(), json!(op));
        self.raw_tool(tool_name, args)
    }

    fn run(&mut self, name: &str, args: Value) -> String {
        let result = self.tool(name, args);
        assert_ne!(
            result["isError"], true,
            "{name} failed with {}",
            result["content"][0]["text"]
        );
        result["content"][0]["text"].as_str().unwrap().to_owned()
    }

    fn fails(&mut self, name: &str, args: Value) -> String {
        let result = self.tool(name, args);
        assert_eq!(result["isError"], true, "{name} should have failed");
        result["content"][0]["text"].as_str().unwrap().to_owned()
    }
}

fn respond(mut stream: TcpStream) {
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut request = [0; 4096];
    let Ok(n) = stream.read(&mut request) else {
        return;
    };
    let request = String::from_utf8_lossy(&request[..n]);
    let url = request.split_whitespace().nth(1).unwrap_or("/");
    let body = if url == "/" {
        r#"<title>Native Brave test</title><h1><a href="/form">Start test</a></h1>"#.to_owned()
    } else if url.starts_with("/done") {
        if url.contains("q=Brave+works") && url.contains("color=green") && url.contains("terms=on")
        {
            format!(
                "<title>Completed</title><h1>Form verified</h1>{}<button>Bottom</button>",
                "<p>Test row</p>".repeat(100)
            )
        } else {
            format!(
                "<title>Incomplete</title><h1>Check form {}</h1>",
                url.replace('<', "")
            )
        }
    } else {
        r#"<!doctype html><meta charset="UTF-8"><title>Brave bridge test</title>
        <h1>Local test page</h1><form autocomplete="off" action="/done">
        <label>Query <input name="q" value="replace me"></label>
        <label>Color <select name="color"><option>red</option><option>green</option><option>blue</option></select></label>
        <label><input type="checkbox" name="terms">I agree</label>
        <button type="submit"><span>Check</span></button></form>
        <label>Secret <input disabled type="password" autocomplete="off" value="never-print-me"></label>
        <button disabled>Disabled</button><button>Same</button><button>Same</button>
        <p>End of form</p>"#.to_owned()
    };
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-type: text/html; charset=utf-8\r\nContent-length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

fn fixture() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            thread::spawn(move || respond(stream));
        }
    });
    format!("http://{address}/")
}

fn tab_id(output: &str) -> String {
    let id = output
        .split_once("Tab ")
        .unwrap()
        .1
        .split_whitespace()
        .next()
        .unwrap();
    assert!(id.len() == 8 && id.bytes().all(|b| b.is_ascii_hexdigit()));
    id.to_string()
}

fn reference<'a>(view: &'a str, name: &str) -> &'a str {
    let line = view
        .lines()
        .find(|s| s.contains(name) && s.starts_with('@'))
        .unwrap_or_else(|| panic!("Missing {name} in {view}"));
    line.split_whitespace().next().unwrap()
}

fn exercise(client: &mut Mcp, tab: &str, port: u16, live: bool) {
    let page = client.run("snapshot", json!({"tab":tab}));
    assert!(
        page.contains("Local test page") && !page.contains("never-print-me"),
        "{page}"
    );
    let query = reference(&page, "textbox Query");
    assert!(
        client
            .fails("click", json!({"tab":tab,"target":"Same"}))
            .contains("More than one")
    );
    assert!(
        client
            .fails("click", json!({"tab":tab,"target":"Disabled"}))
            .contains("disabled")
    );
    let output = Command::new(EXE)
        .args(["--port", &port.to_string(), "snapshot", tab, "Query"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8(output.stdout).unwrap().contains(query));
    let filled = client.run("fill", json!({"tab":tab,"target":query,"text":"Brave"}));
    assert!(filled.contains("filled"), "{filled}");
    client.run("press", json!({"tab":tab,"key":"End"}));
    client.run("type", json!({"tab":tab,"text":" works"}));
    let selected = client.tool(
        "select",
        json!({"tab":tab,"target":"Color","option":"green"}),
    );
    assert_ne!(
        selected["isError"],
        true,
        "{selected} {}",
        client.run("snapshot", json!({"tab":tab}))
    );
    let checked = client.run(
        "click",
        json!({"tab":tab,"target":reference(&page, "checkbox")}),
    );
    assert!(
        checked.contains("checked") && !checked.contains("unchecked"),
        "{checked}"
    );
    let shot = client.tool("screenshot", json!({"tab":tab}));
    assert_eq!(
        shot["content"][1]["type"], "image",
        "{}",
        shot["content"][0]["text"]
    );
    assert!(
        shot["content"][1]["data"]
            .as_str()
            .unwrap()
            .starts_with("iVBOR")
    );
    let sent = client.run("click", json!({"tab":tab,"target":"Check"}));
    assert!(sent.contains("Form verified"), "{sent}");
    client.run(
        "wait",
        json!({"tab":tab,"text":"Form verified","timeout_ms":1000}),
    );
    client.fails("fill", json!({"tab":tab,"target":query,"text":"refused"}));
    if !live {
        client.run("navigate", json!({"tab":tab,"destination":"back"}));
        client.run("wait", json!({"tab":tab,"text":"Local test page"}));
        client.run("navigate", json!({"tab":tab,"destination":"forward"}));
        client.run("wait", json!({"tab":tab,"text":"Form verified"}));
        let scroll = client.run("scroll", json!({"tab":tab,"direction":"down","pixels":260}));
        assert!(!scroll.starts_with("Page position x=0 y=0."), "{scroll}");
        client.run("drag", json!({"tab":tab,"from":"10,10","to":"20,20"}));
        client.run("focus", json!({"tab":tab}));
        let foreground = client.run("snapshot", json!({"tab":"active","filter":"verified"}));
        assert_eq!(tab_id(&foreground), tab);
        assert!(foreground.contains("Form verified"));
        assert!(
            client
                .run("tabs", json!({"filter":"current"}))
                .contains("[active]")
        );
        let mut other = Mcp::connect(port);
        assert!(
            other
                .run("snapshot", json!({"tab":tab}))
                .contains("Form verified")
        );
        let binary = fs::File::open(EXE).unwrap();
        binary.lock().unwrap();
        assert!(other.run("tabs", json!({"filter":tab})).contains(tab));
        let tab = tab.to_owned();
        let action = thread::spawn(move || other.run("press", json!({"tab":tab,"key":"Home"})));
        thread::sleep(Duration::from_millis(400));
        let waiting = !action.is_finished();
        drop(binary);
        assert!(action.join().unwrap().contains("Key sent"));
        assert!(waiting, "Input must wait for an action in another client");
    }
}

fn browser_test(port: u16, live: bool, runtime: Option<&Path>) {
    let mut client = Mcp::connect_at(port, runtime);
    let status = client.run("status", json!({}));
    assert!(status.contains("Brave connected"));
    if runtime.is_some() {
        assert!(status.contains("via the user service"));
    }
    let url = fixture();
    // Exercise batched act with implicit tab carryover (open -> wait -> click)
    let page = client.raw_run(
        "act",
        json!({
            "steps": [
                {"op": "open", "url": url},
                {"op": "wait", "text": "Start test", "timeout_ms": 5000},
                {"op": "click", "target": "Start test"}
            ]
        }),
    );
    assert!(
        page.contains("Batch steps:") && page.contains("Local test page"),
        "{page}"
    );
    let tab = tab_id(&page);
    let test = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert!(client.run("tabs", json!({"filter":url})).contains(&tab));
        exercise(&mut client, &tab, port, live);
    }));
    client.run("close", json!({"tab":tab}));
    if let Err(error) = test {
        std::panic::resume_unwind(error)
    }
    assert!(!client.run("tabs", json!({"filter":url})).contains(&tab));
}

#[test]
fn tools_are_discoverable_without_a_browser() {
    let mut client = Mcp::connect(0);
    let list = client.request("tools/list", json!({}));
    let tools = list["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 2);
    let inspect = tools.iter().find(|t| t["name"] == "inspect").unwrap();
    let act = tools.iter().find(|t| t["name"] == "act").unwrap();
    assert_eq!(inspect["annotations"]["readOnlyHint"], true);
    assert_eq!(inspect["annotations"]["idempotentHint"], true);
    assert_eq!(act["annotations"]["readOnlyHint"], false);
    assert_eq!(act["annotations"]["destructiveHint"], true);
    assert!(client.fails("status", json!({})).contains("offline"));
}

#[test]
fn isolated_brave() {
    if browser_path().is_none() {
        return;
    }
    let profile = Profile::start();
    browser_test(profile.port, false, None);
}

#[test]
fn isolated_brave_service() {
    use std::os::unix::fs::PermissionsExt;
    if browser_path().is_none() {
        return;
    }
    let profile = Profile::start();
    let port = profile.port;
    let temp = tempfile::tempdir().unwrap();
    let socket = temp.path().join(format!("brave-agent/control-{port}.sock"));
    let serve = || {
        let process = Process(
            Command::new(EXE)
                .args(["--port", &port.to_string(), "serve"])
                .env("XDG_RUNTIME_DIR", temp.path())
                .spawn()
                .unwrap(),
        );
        let start = Instant::now();
        while std::os::unix::net::UnixStream::connect(&socket).is_err() {
            assert!(start.elapsed().as_secs() < 5, "No private socket");
            thread::sleep(Duration::from_millis(30));
        }
        assert_eq!(
            fs::metadata(&socket).unwrap().permissions().mode() & 0o777,
            0o600
        );
        process
    };
    let first = serve();
    let mut client = Mcp::connect_at(port, Some(temp.path()));
    let tabs = client.run("tabs", json!({}));
    assert!(
        client
            .run("status", json!({}))
            .contains("via the user service")
    );
    drop(first);
    let _replacement = serve();
    let after = client.run("tabs", json!({}));
    assert_eq!(tab_id(&tabs), tab_id(&after));
    assert_eq!(tabs.lines().count(), after.lines().count());
    assert!(after.ends_with("about:blank"));
    assert!(
        client
            .run("status", json!({}))
            .contains("via the user service")
    );
    browser_test(port, false, Some(temp.path()));
}

#[test]
#[ignore = "Uses one temporary background tab in the user's Brave session"]
fn live_brave() {
    browser_test(9222, true, None);
}
