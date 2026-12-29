use anyhow::{Context, Result, bail, ensure};
use futures_util::{SinkExt, StreamExt};
use reqwest::{Client, redirect::Policy};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{fs, path::Path, time::Duration};
use tokio::{net::TcpStream, time::timeout};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};
use url::{Position, Url};

pub const DEFAULT_PORT: u16 = 9222;
const CONNECT: Duration = Duration::from_secs(3);

pub struct Cdp {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    sequence: u64,
    session: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tab {
    #[serde(rename = "targetId")]
    pub id: String,
    pub title: String,
    pub url: String,
    pub opener_id: Option<String>,
    #[serde(default)]
    pub browser_context_id: String,
    #[serde(skip)]
    pub active: bool,
}

pub fn field<'a>(v: &'a Value, name: &str) -> Result<&'a str> {
    v[name]
        .as_str()
        .with_context(|| format!("Missing {name} in Brave response"))
}

pub fn page_url(input: &str) -> Result<Url> {
    let url = Url::parse(input.trim()).context("Use a complete http:// or https:// URL")?;
    ensure!(
        matches!(url.scheme(), "http" | "https") && url.has_host(),
        "Only HTTP and HTTPS pages can be opened"
    );
    ensure!(
        url.username().is_empty() && url.password().is_none(),
        "Credentials in a URL are not allowed"
    );
    Ok(url)
}

pub fn short_text(s: &str, limit: usize) -> String {
    let words = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut letters = words.chars().filter(|c| {
        !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    });
    let mut out = letters.by_ref().take(limit).collect::<String>();
    if letters.next().is_some() {
        out.push('…');
    }
    out
}

impl Tab {
    pub fn short_id(&self) -> &str {
        self.id.get(..8).unwrap_or(&self.id)
    }

    pub fn summary(&self) -> String {
        let address = public_url(&self.url).unwrap_or_else(|| "about:blank".to_owned());
        format!(
            "Tab {}{}  {}  {}",
            self.short_id(),
            if self.active { " [active]" } else { "" },
            short_text(&self.title, 140),
            address
        )
    }

    pub fn matches(&self, filter: &str) -> bool {
        if is_active_query(filter) {
            return self.active;
        }
        if self.id.eq_ignore_ascii_case(filter) {
            return true;
        }
        self.summary()
            .to_lowercase()
            .contains(&filter.to_lowercase())
    }
}

pub fn public_url(value: &str) -> Option<String> {
    page_url(value)
        .ok()
        .map(|u| short_text(&u[..Position::AfterPath], 180))
}

pub fn is_active_query(query: &str) -> bool {
    query.eq_ignore_ascii_case("active") || query.eq_ignore_ascii_case("current")
}

fn mark_active(tabs: &mut [Tab], active: &[Tab]) {
    let [selected] = active else { return };
    let mut candidates = tabs.iter_mut().filter(|tab| {
        tab.browser_context_id == selected.browser_context_id
            && tab.url == selected.url
            && tab.title == selected.title
    });
    if let Some(first) = candidates.next()
        && candidates.next().is_none()
    {
        first.active = true;
    }
}

pub fn find_tab(tabs: &[Tab], query: &str) -> Result<Tab> {
    let query = query.trim();
    ensure!(!query.is_empty(), "Use a tab ID from tabs");
    if is_active_query(query) {
        return tabs.iter().find(|t| t.active).cloned().context(
            "No unambiguous active web page. Use tabs with a site or title and select its ID.",
        );
    }
    let id = query.len() >= 8 && query.bytes().all(|b| b.is_ascii_hexdigit());
    let matches = tabs
        .iter()
        .filter(|t| {
            if id {
                t.short_id().eq_ignore_ascii_case(query) || t.id.eq_ignore_ascii_case(query)
            } else {
                t.matches(query)
            }
        })
        .collect::<Vec<_>>();
    match matches.as_slice() {
        [tab] => Ok((*tab).clone()),
        [] => bail!("Tab not found. Call tabs to locate it or open a new tab."),
        _ => bail!("Multiple tabs match. Use an exact ID from tabs."),
    }
}

pub fn listener(port: u16) -> Result<String> {
    let address = format!("0100007F:{port:04X}");
    let table = fs::read_to_string("/proc/self/net/tcp")?;
    table.lines().find_map(|row| {
        let cols: Vec<_> = row.split_ascii_whitespace().collect();
        (cols.len() > 9 && cols[1] == address && cols[3] == "0A").then(|| cols[9].to_string())
    }).with_context(|| format!("Brave is offline at 127.0.0.1:{port}. Use open with the requested URL to start the configured Brave desktop app."))
}

fn verify_owner(port: u16) -> Result<()> {
    let socket = format!("socket:[{}]", listener(port)?);
    for entry in fs::read_dir("/proc")?.flatten() {
        if !entry
            .file_name()
            .as_encoded_bytes()
            .iter()
            .all(u8::is_ascii_digit)
        {
            continue;
        }
        let process = entry.path();
        let Ok(exe) = fs::read_link(process.join("exe")) else {
            continue;
        };
        if !matches!(
            exe.file_name().and_then(|s| s.to_str()),
            Some("brave" | "brave-browser" | "brave (deleted)")
        ) {
            continue;
        }
        let Ok(files) = fs::read_dir(process.join("fd")) else {
            continue;
        };
        if files
            .flatten()
            .any(|fd| fs::read_link(fd.path()).is_ok_and(|s| s == Path::new(&socket)))
        {
            return Ok(());
        }
    }
    bail!("Cannot verify that Brave owns 127.0.0.1:{port}. Refusing to drive a different browser.")
}

fn websocket_address(port: u16, raw: &str) -> Result<String> {
    let url = Url::parse(raw)?;
    ensure!(
        url.scheme() == "ws"
            && url.port_or_known_default() == Some(port)
            && matches!(url.host_str(), Some("127.0.0.1" | "localhost"))
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.path().strip_prefix("/devtools/browser/").is_some_and(
                |s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
            ),
        "Brave did not advertise a local browser socket"
    );
    Ok(format!("ws://127.0.0.1:{port}{}", url.path()))
}

impl Cdp {
    pub async fn connect(port: u16) -> Result<Self> {
        verify_owner(port)?;
        let client = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .timeout(CONNECT)
            .build()?;
        let info: Value = client
            .get(format!("http://127.0.0.1:{port}/json/version"))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let url = websocket_address(port, field(&info, "webSocketDebuggerUrl")?)?;
        let (socket, _) = timeout(CONNECT, connect_async(url))
            .await
            .context("Brave did not answer")??;
        Ok(Self {
            socket,
            sequence: 0,
            session: None,
        })
    }

    pub async fn browser(&mut self, method: &str, args: Value) -> Result<Value> {
        self.send(method, args, None).await
    }

    pub async fn page(&mut self, method: &str, args: Value) -> Result<Value> {
        let session = self.session.clone().context("No tab attached")?;
        self.send(method, args, Some(session)).await
    }

    async fn enqueue(&mut self, method: &str, args: Value, session: Option<String>) -> Result<()> {
        self.sequence += 1;
        let mut request = json!({"id":self.sequence, "method":method, "params":args});
        if let Some(session) = session {
            request["sessionId"] = session.into();
        }
        self.socket
            .send(Message::Text(request.to_string().into()))
            .await?;
        Ok(())
    }

    pub async fn move_pointer(&mut self, event: Value) -> Result<()> {
        ensure!(
            event["type"] == "mouseMoved" && self.session.is_some(),
            "Missing pointer target"
        );
        self.enqueue("Input.dispatchMouseEvent", event, self.session.clone())
            .await
    }

    async fn send(&mut self, method: &str, args: Value, session: Option<String>) -> Result<Value> {
        timeout(Duration::from_secs(8), async {
            self.enqueue(method, args, session).await?;
            while let Some(msg) = self.socket.next().await {
                match msg? {
                    Message::Text(s) => {
                        let mut response: Value = serde_json::from_str(&s)?;
                        if response["id"].as_u64() != Some(self.sequence) {
                            continue;
                        }
                        if let Some(error) = response.get("error") {
                            let detail = error["message"].as_str().unwrap_or("protocol error");
                            bail!("Brave {method}: {}", short_text(detail, 240));
                        }
                        return Ok(response["result"].take());
                    }
                    Message::Ping(_) => self.socket.flush().await?,
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            bail!("Brave disconnected. Check tabs before continuing.")
        })
        .await
        .with_context(|| {
            format!("Brave timed out on {method}. Check the page before repeating any action.")
        })?
    }

    pub async fn tabs(&mut self) -> Result<Vec<Tab>> {
        let contexts = self.browser("Target.getBrowserContexts", json!({})).await?;
        let private = contexts["browserContextIds"]
            .as_array()
            .context("Missing browser contexts")?;
        let targets = self
            .browser(
                "Target.getTargets",
                json!({"filter":[{"type":"page"},{"type":"tab"}]}),
            )
            .await?;
        let mut tabs = Vec::new();
        let mut active = Vec::new();
        for target in targets["targetInfos"]
            .as_array()
            .context("Missing tab list")?
        {
            if !target["subtype"].is_null() {
                continue;
            }
            let tab: Tab = serde_json::from_value(target.clone())?;
            if private.iter().any(|ctx| ctx == &tab.browser_context_id) {
                continue;
            }
            if target["type"] == "tab" && target["embedderData"]["tabActive"] == true {
                active.push(tab);
            } else if target["type"] == "page"
                && (tab.url == "about:blank" || page_url(&tab.url).is_ok())
            {
                tabs.push(tab);
            }
        }
        mark_active(&mut tabs, &active);
        tabs.sort_by_key(|t| !t.active);
        Ok(tabs)
    }

    pub async fn attach(&mut self, id: &str) -> Result<()> {
        let result = self
            .browser(
                "Target.attachToTarget",
                json!({"targetId":id, "flatten":true}),
            )
            .await?;
        self.session = Some(field(&result, "sessionId")?.to_owned());
        self.ensure_web_page().await?;
        Ok(())
    }

    pub async fn ensure_web_page(&mut self) -> Result<String> {
        let tree = self.page("Page.getFrameTree", json!({})).await?;
        let frame = &tree["frameTree"]["frame"];
        let url = field(frame, "url")?;
        ensure!(
            url == "about:blank" || page_url(url).is_ok(),
            "The tab is no longer a web page"
        );
        Ok(field(frame, "loaderId")?.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(id: &str) -> Tab {
        Tab {
            id: id.into(),
            title: "A test".into(),
            url: "https://example.com/demo?key=private#extra".into(),
            opener_id: None,
            browser_context_id: String::new(),
            active: false,
        }
    }

    #[test]
    fn active_tab_must_be_unique() {
        let mut pages = [sample("AA123400"), sample("CC125600")];
        let selected = [sample("44556677")];
        mark_active(&mut pages, &selected);
        assert!(find_tab(&pages, "active").is_err());
        pages[1].title = "Another title".into();
        mark_active(&mut pages, &selected);
        assert_eq!(find_tab(&pages, "current").unwrap().id, "AA123400");
    }

    #[test]
    fn sensitive_urls_and_non_web_pages() {
        for bad in [
            "https://a:b@host/",
            "file:///etc/passwd",
            "javascript:void(0)",
            "brave://settings",
            "chrome://history",
            "data:text/html,x",
        ] {
            assert!(page_url(bad).is_err());
        }
        assert_eq!(
            sample("ABCDEF0012").summary(),
            "Tab ABCDEF00  A test  https://example.com/demo"
        );
    }

    #[test]
    fn socket_stays_local() {
        assert!(websocket_address(9222, "ws://127.0.0.1:9222/devtools/browser/4d-c3").is_ok());
        for bad in [
            "ws://host.test:9222/devtools/browser/f",
            "ws://127.0.0.1:9223/devtools/browser/f",
            "ws://127.0.0.1:9222/devtools/page/f",
        ] {
            assert!(websocket_address(9222, bad).is_err());
        }
    }

    #[test]
    fn ambiguous_or_closed_tab_never_falls_back() {
        let tabs = [sample("AB12567800"), sample("BB12345698")];
        assert!(find_tab(&tabs, "example.com").is_err());
        assert!(find_tab(&tabs, "a").is_err());
        assert!(find_tab(&tabs, "deadbeef").is_err());
        assert_eq!(find_tab(&tabs, "ab125678").unwrap().id, "AB12567800");
    }
}
