use crate::{
    action::Action,
    cdp::{Cdp, Tab, field, find_tab, is_active_query, page_url},
    input,
    view::View,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use std::{
    fs::{File, TryLockError},
    time::Duration,
};
use tokio::time::{Instant, sleep, timeout};

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Reply {
    pub text: String,
    pub png: Option<String>,
}

impl Reply {
    fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            png: None,
        }
    }
}

pub async fn run(port: u16, action: Action, managed: bool) -> Result<Reply> {
    timeout(Duration::from_secs(42), dispatch(port, action, managed))
        .await
        .context("Brave took too long. Inspect the page before retrying an action.")?
}

async fn input_lock() -> Result<File> {
    let file = File::open("/proc/self/exe")?;
    let until = Instant::now() + Duration::from_secs(12);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if Instant::now() < until => {
                sleep(Duration::from_millis(30)).await;
            }
            Err(TryLockError::WouldBlock) => bail!("Another agent is using Brave. No input sent."),
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
    }
}

async fn dispatch(port: u16, action: Action, managed: bool) -> Result<Reply> {
    if let Action::Open(request) = &action {
        page_url(&request.url)?;
    }
    let started = if matches!(action, Action::Tabs(_) | Action::Open(_))
        || (matches!(
            action,
            Action::Snapshot(_) | Action::Screenshot(_) | Action::Focus(_)
        ) && action.tab().is_some_and(is_active_query))
    {
        crate::launch::for_request(port, managed).await?
    } else {
        false
    };
    let _input = match action {
        Action::Status(_) | Action::Tabs(_) | Action::Snapshot(_) | Action::Wait(_) => None,
        _ => Some(input_lock().await?),
    };
    let mut cdp = Cdp::connect(port).await?;
    let tabs = cdp.tabs().await?;
    let tab = match &action {
        Action::Status(_) => {
            let via = if managed { " via the user service" } else { "" };
            return Ok(Reply::text(format!(
                "Brave connected locally on 127.0.0.1:{port}{via}. {} web tabs available.",
                tabs.len()
            )));
        }
        Action::Tabs(q) => {
            let filter = q.filter.as_deref().unwrap_or_default().trim();
            let mut rows = tabs
                .iter()
                .filter(|t| t.matches(filter))
                .map(Tab::summary)
                .take(101)
                .collect::<Vec<_>>();
            if rows.is_empty() && is_active_query(filter) {
                rows.push("No unambiguous active web page. Use tabs with a site or title and select its ID.".into());
            } else if rows.is_empty() {
                rows.push("No matching web tabs. Use open with an HTTP(S) URL.".into());
            }
            if rows.len() > 100 {
                rows[100] = "More tabs available. Narrow the filter.".into();
            }
            return Ok(Reply::text(rows.join("\n")));
        }
        Action::Open(a) => {
            let url = page_url(&a.url)?;
            let created = cdp
                .browser(
                    "Target.createTarget",
                    json!({"url":"about:blank","background":!(a.foreground || started)}),
                )
                .await?;
            let id = field(&created, "targetId")?.to_owned();
            cdp.attach(&id).await?;
            navigate(&mut cdp, url.as_str())
                .await
                .with_context(|| format!("Opened tab {} but navigation failed", &id[..8]))?;
            return observed(&mut cdp, &id, &tabs, "Opened").await;
        }
        _ => find_tab(&tabs, action.tab().context("Missing tab")?)?,
    };
    if let Action::Close(a) = &action {
        ensure!(
            tab.id.eq_ignore_ascii_case(&a.tab) || tab.short_id().eq_ignore_ascii_case(&a.tab),
            "Close requires an exact tab ID"
        );
        let result = cdp
            .browser("Target.closeTarget", json!({"targetId":tab.id}))
            .await?;
        ensure!(result["success"] == true, "Brave did not close this tab");
        return Ok(Reply::text(format!(
            "Close requested for tab {}.",
            tab.short_id()
        )));
    }
    if matches!(action, Action::Focus(_)) {
        cdp.browser("Target.activateTarget", json!({"targetId":tab.id}))
            .await?;
        return Ok(Reply::text(format!("Focused {}", tab.summary())));
    }
    cdp.attach(&tab.id).await?;
    if matches!(
        action,
        Action::Fill(_)
            | Action::Select(_)
            | Action::Type(_)
            | Action::Press(_)
            | Action::Click(_)
            | Action::Drag(_)
    ) {
        cdp.page(
            "Emulation.setFocusEmulationEnabled",
            json!({"enabled":true}),
        )
        .await?;
    }
    let render = matches!(action, Action::Scroll(_) | Action::Screenshot(_));
    if render {
        cdp.page(
            "Page.startScreencast",
            json!({"format":"jpeg","quality":1,"maxWidth":8,"maxHeight":8}),
        )
        .await?;
    }
    let position;
    let outcome = match action {
        Action::Snapshot(a) => {
            let tree = View::read(&mut cdp).await?;
            let body = tree.render(
                a.filter.as_deref().unwrap_or_default(),
                a.offset,
                a.controls,
                16_000,
            );
            return Ok(Reply::text(format!("{}\n{body}", tab.summary())));
        }
        Action::Screenshot(_) => {
            let (w, h) = input::viewport(&mut cdp).await?;
            let metrics = cdp.page("Page.getLayoutMetrics", json!({})).await?;
            let rect = &metrics["cssVisualViewport"];
            let img = cdp.page("Page.captureScreenshot", json!({"format":"png","fromSurface":true,"captureBeyondViewport":true,"clip":{"x":rect["pageX"],"y":rect["pageY"],"width":w,"height":h,"scale":1}})).await?;
            cdp.page("Page.stopScreencast", json!({})).await?;
            return Ok(Reply {
                text: format!(
                    "{}\nViewport {w} × {h} CSS pixels. Use these dimensions for x,y.",
                    tab.summary()
                ),
                png: Some(field(&img, "data")?.to_owned()),
            });
        }
        Action::Wait(a) => {
            let delay = a.timeout_ms.unwrap_or(8000).min(30000);
            let deadline = Instant::now() + Duration::from_millis(delay);
            ensure!(
                !a.text.trim().is_empty(),
                "Use a nonempty piece of page text"
            );
            loop {
                let tree = View::read(&mut cdp).await?;
                if tree.contains(&a.text) {
                    return Ok(Reply::text(format!(
                        "Found in {}\n{}",
                        tab.summary(),
                        tree.render(&a.text, 0, false, 4800)
                    )));
                }
                if Instant::now() >= deadline {
                    bail!("Text did not appear within {delay} ms. Inspect a fresh snapshot.")
                }
                sleep(Duration::from_millis(200)).await;
            }
        }
        Action::Click(a) => {
            input::click(&mut cdp, &a.target, a.mode.as_deref().unwrap_or("click")).await?;
            "Pointer action sent"
        }
        Action::Drag(a) => {
            input::drag(&mut cdp, &a.from, &a.to).await?;
            "Dragged"
        }
        Action::Fill(a) => {
            input::fill(&mut cdp, &a.target, &a.text, a.submit).await?;
            "Field input sent"
        }
        Action::Select(a) => {
            input::select(&mut cdp, &a.target, &a.option).await?;
            "Option selected"
        }
        Action::Press(a) => {
            input::press(&mut cdp, &a.key).await?;
            "Key sent"
        }
        Action::Type(a) => {
            let tree = View::read(&mut cdp).await?;
            ensure!(
                tree.nodes
                    .iter()
                    .any(|n| n.flagged("focused") && n.editable),
                "Focus an editable field or use fill"
            );
            input::insert(&mut cdp, &a.text).await?;
            "Text sent"
        }
        Action::Scroll(a) => {
            input::scroll(&mut cdp, &a.direction, a.pixels, a.at.as_deref()).await?;
            sleep(Duration::from_millis(180)).await;
            let metrics = cdp.page("Page.getLayoutMetrics", json!({})).await?;
            let rect = &metrics["cssVisualViewport"];
            position = format!("Page position x={} y={}", rect["pageX"], rect["pageY"]);
            &position
        }
        Action::Navigate(a) => {
            navigate(&mut cdp, &a.destination).await?;
            "Navigated"
        }
        _ => unreachable!(),
    };
    if render {
        cdp.page("Page.stopScreencast", json!({})).await?;
    }
    observed(&mut cdp, &tab.id, &tabs, outcome).await
}

async fn navigate(cdp: &mut Cdp, destination: &str) -> Result<()> {
    match destination {
        "reload" => {
            cdp.page("Page.reload", json!({})).await?;
        }
        "back" | "forward" => {
            let history = cdp.page("Page.getNavigationHistory", json!({})).await?;
            let i = history["currentIndex"]
                .as_i64()
                .context("Missing history index")?
                + if destination == "back" { -1 } else { 1 };
            let entry = &history["entries"][usize::try_from(i).context("No earlier page")?];
            let url = entry["url"].as_str().context("No page in that direction")?;
            page_url(url)?;
            cdp.page(
                "Page.navigateToHistoryEntry",
                json!({"entryId":entry["id"]}),
            )
            .await?;
        }
        _ => {
            let url = page_url(destination)?;
            let response = cdp
                .page("Page.navigate", json!({"url":url.as_str()}))
                .await?;
            if let Some(message) = response["errorText"].as_str() {
                bail!("Navigation failed with {message}")
            }
        }
    }
    Ok(())
}

async fn observed(cdp: &mut Cdp, id: &str, prior: &[Tab], outcome: &str) -> Result<Reply> {
    sleep(Duration::from_millis(180)).await;
    let mut result = format!("{outcome}. Tab {}", &id[..8]);
    let Ok(tabs) = cdp.tabs().await else {
        return Ok(Reply::text(format!(
            "{result}. Recheck tabs before repeating an action."
        )));
    };
    if let Some(tab) = tabs.iter().find(|tab| tab.id == id) {
        result = format!("{outcome}. {}", tab.summary());
    } else {
        result.push_str(" is no longer an accessible web tab.");
    }
    for new in tabs
        .iter()
        .filter(|t| t.opener_id.as_deref() == Some(id) && !prior.iter().any(|old| old.id == t.id))
        .take(3)
    {
        result.push_str(&format!("\nNew {}", new.summary()));
    }
    match View::read(cdp).await {
        Ok(tree) => result.push_str(&format!("\n{}", tree.render("", 0, false, 4800))),
        Err(_) => result.push_str("\nPage changed. Take a fresh snapshot or check tabs."),
    }
    Ok(Reply::text(result))
}
