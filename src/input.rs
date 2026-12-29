use crate::{cdp::Cdp, view::View};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::sleep;

#[derive(Clone, Copy, Debug)]
struct Point {
    x: f64,
    y: f64,
}

impl Point {
    fn parse(label: &str) -> Option<Self> {
        let (x, y) = label.split_once(',')?;
        Some(Self {
            x: x.trim().parse().ok()?,
            y: y.trim().parse().ok()?,
        })
    }

    fn inside(&self, width: f64, height: f64) -> bool {
        self.x >= 0.0 && self.y >= 0.0 && self.x < width && self.y < height
    }
}

pub async fn viewport(cdp: &mut Cdp) -> Result<(f64, f64)> {
    let metrics = cdp.page("Page.getLayoutMetrics", json!({})).await?;
    let view = &metrics["cssVisualViewport"];
    Ok((
        view["clientWidth"].as_f64().context("Missing width")?,
        view["clientHeight"].as_f64().context("Missing height")?,
    ))
}

async fn hit(cdp: &mut Cdp, p: Point, id: i64) -> Result<bool> {
    let top = cdp
        .page(
            "DOM.getNodeForLocation",
            json!({"x":p.x as i32,"y":p.y as i32}),
        )
        .await?;
    if top["backendNodeId"] == id {
        return Ok(true);
    }
    let tree = cdp
        .page(
            "Accessibility.getPartialAXTree",
            json!({"backendNodeId":top["backendNodeId"],"fetchRelatives":true}),
        )
        .await?;
    let nodes = tree["nodes"]
        .as_array()
        .context("Cannot verify the control under the pointer")?;
    let mut current = nodes.first();
    for _ in 0..nodes.len() {
        let Some(node) = current else { break };
        if node["backendDOMNodeId"] == id {
            return Ok(true);
        }
        current = nodes.iter().find(|n| n["nodeId"] == node["parentId"]);
    }
    Ok(false)
}

async fn locate(cdp: &mut Cdp, target: &str, scroll: bool) -> Result<Point> {
    let (w, h) = viewport(cdp).await?;
    if let Some(p) = Point::parse(target) {
        ensure!(
            p.inside(w, h),
            "Coordinates must be inside the {w} × {h} viewport"
        );
        return Ok(p);
    }
    let tree = View::read(cdp).await?;
    let node = tree.resolve(target)?;
    let params = json!({"backendNodeId":node.id});
    if scroll {
        cdp.page("DOM.scrollIntoViewIfNeeded", params.clone())
            .await?;
    }
    let boxes = cdp.page("DOM.getContentQuads", params).await?;
    for quad in boxes["quads"].as_array().context("No control geometry")? {
        let Some(coords) = quad.as_array() else {
            continue;
        };
        if coords.len() != 8 {
            continue;
        }
        let mut bounds = [w, h, 0.0f64, 0.0f64];
        for pair in coords.as_chunks::<2>().0 {
            let x = pair[0].as_f64().context("Missing x coordinate")?;
            let y = pair[1].as_f64().context("Missing y coordinate")?;
            bounds[0] = bounds[0].min(x);
            bounds[1] = bounds[1].min(y);
            bounds[2] = bounds[2].max(x);
            bounds[3] = bounds[3].max(y);
        }
        let [l, t, r, b] = bounds;
        if r <= l || b <= t {
            continue;
        }
        for (u, v) in [(0.5, 0.5), (0.25, 0.25), (0.75, 0.75)] {
            let p = Point {
                x: l + u * (r - l),
                y: t + v * (b - t),
            };
            if p.inside(w, h) && hit(cdp, p, node.id).await? {
                return Ok(p);
            }
        }
    }
    bail!("The control is covered or off screen. Check a screenshot before proceeding.")
}

async fn pointer(cdp: &mut Cdp, kind: &str, p: Point, button: &str, count: u8) -> Result<()> {
    let params = json!({
        "type":kind, "x":p.x, "y":p.y, "button":button, "clickCount":count,
        "buttons":if button == "none" || kind == "mouseReleased" { 0 } else if button == "right" { 2 } else { 1 },
    });
    if kind == "mouseMoved" {
        return cdp.move_pointer(params).await;
    }
    cdp.page("Input.dispatchMouseEvent", params).await?;
    Ok(())
}

pub async fn click(cdp: &mut Cdp, target: &str, mode: &str) -> Result<()> {
    ensure!(
        matches!(mode, "click" | "hover" | "right" | "double"),
        "Use click, hover, right or double"
    );
    let p = locate(cdp, target, true).await?;
    pointer(cdp, "mouseMoved", p, "none", 0).await?;
    if mode == "hover" {
        return Ok(());
    }
    let button = if mode == "right" { "right" } else { "left" };
    for count in 1..=if mode == "double" { 2 } else { 1 } {
        pointer(cdp, "mousePressed", p, button, count).await?;
        pointer(cdp, "mouseReleased", p, button, count).await?;
    }
    Ok(())
}

pub async fn drag(cdp: &mut Cdp, from: &str, to: &str) -> Result<()> {
    let a = locate(cdp, from, false).await?;
    let b = locate(cdp, to, false).await?;
    pointer(cdp, "mouseMoved", a, "none", 0).await?;
    pointer(cdp, "mousePressed", a, "left", 1).await?;
    for i in 1..=12 {
        let t = i as f64 / 12.0;
        let p = Point {
            x: a.x + (b.x - a.x) * t,
            y: a.y + (b.y - a.y) * t,
        };
        if let Err(error) = pointer(cdp, "mouseMoved", p, "left", 0).await {
            let _ = pointer(cdp, "mouseReleased", p, "left", 1).await;
            return Err(error);
        }
        sleep(Duration::from_millis(12)).await;
    }
    pointer(cdp, "mouseReleased", b, "left", 1).await
}

pub async fn scroll(
    cdp: &mut Cdp,
    direction: &str,
    pixels: Option<u32>,
    at: Option<&str>,
) -> Result<()> {
    let (w, h) = viewport(cdp).await?;
    let p = match at {
        Some(s) => locate(cdp, s, false).await?,
        None => Point {
            x: w / 2.0,
            y: h / 2.0,
        },
    };
    let amount = pixels.map(f64::from).unwrap_or(h * 0.75);
    ensure!(
        (1.0..=100000.0).contains(&amount),
        "Choose 1 to 100000 pixels"
    );
    let (dx, dy) = match direction {
        "down" => (0.0, amount),
        "up" => (0.0, -amount),
        "left" => (-amount, 0.0),
        "right" => (amount, 0.0),
        _ => bail!("Use up, down, left or right"),
    };
    if at.is_some() {
        cdp.page("Input.synthesizeScrollGesture", json!({"x":p.x, "y":p.y, "xDistance":-dx, "yDistance":-dy, "speed":4000, "gestureSourceType":"mouse"})).await?;
    } else {
        let metrics = cdp.page("Page.getLayoutMetrics", json!({})).await?;
        let view = &metrics["cssVisualViewport"];
        let x = view["pageX"].as_f64().context("Missing page X")? + dx;
        let y = view["pageY"].as_f64().context("Missing page Y")? + dy;
        let doc = cdp.page("DOM.getDocument", json!({"depth":1})).await?;
        let root = doc["root"]["children"]
            .as_array()
            .context("Missing page document")?
            .iter()
            .find(|node| node["nodeType"] == 1)
            .context("Missing page root")?;
        cdp.page("DOM.scrollIntoViewIfNeeded", json!({"backendNodeId":root["backendNodeId"],"rect":{"x":x,"y":y,"width":w,"height":h}})).await?;
    }
    Ok(())
}

fn key_params(chord: &str) -> Result<Value> {
    let mut parts: Vec<_> = chord.trim().split('+').collect();
    let name = parts.pop().context("Missing key")?;
    let mut modifiers = 0;
    for modifier in parts {
        modifiers |= match modifier.to_ascii_lowercase().as_str() {
            "alt" => 1,
            "ctrl" | "control" => 2,
            "meta" | "cmd" | "command" => 4,
            "shift" => 8,
            _ => bail!("Unsupported modifier. Use Control, Shift, Alt or Meta."),
        };
    }
    let (key, code, vk, text) = match name.to_ascii_lowercase().as_str() {
        "enter" | "return" => ("Enter", "Enter".to_owned(), 13, "\r"),
        "escape" | "esc" => ("Escape", "Escape".to_owned(), 27, ""),
        "space" => (" ", "Space".to_owned(), 32, " "),
        "tab" => ("Tab", "Tab".to_owned(), 9, ""),
        "backspace" => ("Backspace", "Backspace".to_owned(), 8, ""),
        "delete" => ("Delete", "Delete".to_owned(), 46, ""),
        "home" => ("Home", "Home".to_owned(), 36, ""),
        "end" => ("End", "End".to_owned(), 35, ""),
        "pageup" => ("PageUp", "PageUp".to_owned(), 33, ""),
        "pagedown" => ("PageDown", "PageDown".to_owned(), 34, ""),
        "arrowleft" | "left" => ("ArrowLeft", "ArrowLeft".to_owned(), 37, ""),
        "arrowup" | "up" => ("ArrowUp", "ArrowUp".to_owned(), 38, ""),
        "arrowright" | "right" => ("ArrowRight", "ArrowRight".to_owned(), 39, ""),
        "arrowdown" | "down" => ("ArrowDown", "ArrowDown".to_owned(), 40, ""),
        _ if name.chars().count() == 1 => {
            let c = name.chars().next().unwrap().to_ascii_uppercase();
            let code = if c.is_ascii_digit() {
                format!("Digit{c}")
            } else if c.is_ascii_alphabetic() {
                format!("Key{c}")
            } else {
                String::new()
            };
            (name, code, c as u32, name)
        }
        _ => bail!(
            "Unsupported key. Use type for text or press for a key such as Enter or Shift+Tab."
        ),
    };
    let mut data =
        json!({"key":key, "code":code, "windowsVirtualKeyCode":vk, "modifiers":modifiers});
    if modifiers & 7 == 0 && !text.is_empty() {
        data["text"] = if modifiers == 8 {
            text.to_uppercase()
        } else {
            text.to_owned()
        }
        .into();
    }
    if modifiers == 2 && key.eq_ignore_ascii_case("a") {
        data["commands"] = json!(["selectAll"]);
    }
    Ok(data)
}

pub async fn press(cdp: &mut Cdp, key: &str) -> Result<()> {
    let mut data = key_params(key)?;
    data["type"] = if data["text"].is_null() {
        "rawKeyDown"
    } else {
        "keyDown"
    }
    .into();
    cdp.page("Input.dispatchKeyEvent", data.clone()).await?;
    data.as_object_mut()
        .unwrap()
        .retain(|key, _| !matches!(key.as_str(), "text" | "commands"));
    data["type"] = "keyUp".into();
    cdp.page("Input.dispatchKeyEvent", data).await?;
    Ok(())
}

async fn focus(cdp: &mut Cdp, id: i64) -> Result<()> {
    cdp.page("DOM.focus", json!({"backendNodeId":id})).await?;
    let view = View::read(cdp).await?;
    ensure!(
        view.nodes
            .iter()
            .any(|n| n.id == id && n.flagged("focused")),
        "Brave did not focus that control. Check the current snapshot."
    );
    Ok(())
}

pub async fn insert(cdp: &mut Cdp, text: &str) -> Result<()> {
    ensure!(text.len() <= 256_000, "Text exceeds the 256 KB input limit");
    cdp.page("Input.insertText", json!({"text":text})).await?;
    Ok(())
}

pub async fn fill(cdp: &mut Cdp, target: &str, text: &str, submit: bool) -> Result<()> {
    let tree = View::read(cdp).await?;
    let node = tree.resolve(target)?;
    ensure!(
        node.editable && !node.flagged("readonly"),
        "Target is not an editable field. Try click or select."
    );
    focus(cdp, node.id).await?;
    press(cdp, "Control+a").await?;
    if text.is_empty() {
        press(cdp, "Backspace").await?;
    } else {
        insert(cdp, text).await?;
    }
    if submit {
        press(cdp, "Enter").await?
    }
    Ok(())
}

pub async fn select(cdp: &mut Cdp, target: &str, label: &str) -> Result<()> {
    let tree = View::read(cdp).await?;
    let node = tree.resolve(target)?;
    let dom = cdp
        .page("DOM.describeNode", json!({"backendNodeId":node.id}))
        .await?;
    ensure!(
        dom["node"]["localName"] == "select" && node.role == "combobox",
        "Use click for a custom menu or listbox"
    );
    let subtree = cdp.page("Accessibility.getFullAXTree", json!({})).await?;
    let raw = subtree["nodes"]
        .as_array()
        .context("No options available")?;
    let mut ids = std::collections::HashSet::new();
    let mut choices = Vec::new();
    for item in raw {
        if item["backendDOMNodeId"] == node.id
            || item["parentId"].as_str().is_some_and(|id| ids.contains(id))
        {
            if let Some(id) = item["nodeId"].as_str() {
                ids.insert(id);
            }
            if item["role"]["value"] == "option" {
                let disabled = item["properties"].as_array().is_some_and(|props| {
                    props
                        .iter()
                        .any(|p| p["name"] == "disabled" && p["value"]["value"] == true)
                });
                if !disabled && let Some(name) = item["name"]["value"].as_str() {
                    choices.push(name.trim());
                }
            }
        }
    }
    let label = label.trim().to_lowercase();
    let matches: Vec<_> = choices
        .iter()
        .enumerate()
        .filter(|(_, s)| s.to_lowercase() == label)
        .collect();
    ensure!(
        matches.len() == 1,
        "Use one exact, enabled option from snapshot"
    );
    let index = matches[0].0;
    let current = choices
        .iter()
        .position(|v| node.flags.iter().any(|f| f == v));
    if current == Some(index) {
        return Ok(());
    }
    focus(cdp, node.id).await?;
    let mut prefix = String::new();
    for c in label.chars().take(100) {
        prefix.push(c);
        cdp.page(
            "Input.dispatchKeyEvent",
            json!({"type":"char","text":c.to_string()}),
        )
        .await?;
        if choices
            .iter()
            .filter(|v| v.to_lowercase().starts_with(&prefix))
            .count()
            == 1
        {
            break;
        }
    }
    sleep(Duration::from_millis(50)).await;
    let after = View::read(cdp).await?;
    ensure!(
        after
            .nodes
            .iter()
            .any(|n| n.id == node.id && n.flags.iter().any(|v| v.to_lowercase() == label)),
        "Selection could not be confirmed. Inspect the new view."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_positions() {
        assert_eq!(key_params("Shift+Tab").unwrap()["modifiers"], 8);
        assert_eq!(key_params("Control+a").unwrap()["commands"][0], "selectAll");
        assert_eq!(key_params("Enter").unwrap()["text"], "\r");
        assert!(key_params("wrong+Esc").is_err());
        assert!(!Point::parse("NaN, 0").unwrap().inside(1.0, 1.0));
        assert!(!Point::parse("-1, 0").unwrap().inside(1.0, 1.0));
    }
}
