use crate::cdp::{Cdp, public_url, short_text};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::hash::{DefaultHasher, Hash, Hasher};

pub struct View {
    pub nodes: Vec<Node>,
}

#[derive(Debug)]
pub struct Node {
    pub id: i64,
    pub role: String,
    pub name: String,
    pub reference: String,
    pub flags: Vec<String>,
    pub editable: bool,
}

fn property<'a>(node: &'a Value, key: &str) -> &'a Value {
    node["properties"]
        .as_array()
        .and_then(|props| props.iter().find(|p| p["name"] == key))
        .map(|p| &p["value"]["value"])
        .unwrap_or(&Value::Null)
}

fn is_control(role: &str) -> bool {
    matches!(
        role,
        "button"
            | "link"
            | "textbox"
            | "combobox"
            | "searchbox"
            | "checkbox"
            | "radio"
            | "switch"
            | "slider"
            | "menuitem"
            | "menuitemcheckbox"
            | "menuitemradio"
            | "option"
            | "tab"
            | "treeitem"
            | "spinbutton"
            | "listbox"
            | "DisclosureTriangle"
            | "togglebutton"
            | "menuitembutton"
            | "menuListPopup"
            | "rowheader"
            | "gridcell"
            | "Date"
            | "DateTime"
            | "time"
            | "ColorWell"
    )
}

impl Node {
    fn from_ax(node: &Value, document: &str) -> Option<Self> {
        if node["ignored"] == true {
            return None;
        }
        let role = node["role"]["value"].as_str()?;
        if matches!(
            role,
            "InlineTextBox" | "LineBreak" | "paragraph" | "none" | "ListMarker"
        ) {
            return None;
        }
        let id = node["backendDOMNodeId"].as_i64().unwrap_or(0);
        let editable = property(node, "editable").is_string()
            || matches!(role, "textbox" | "searchbox" | "spinbutton");
        let control = id > 0
            && (is_control(role) || editable || property(node, "focusable") == true)
            && role != "RootWebArea";
        let name = short_text(
            node["name"]["value"].as_str().unwrap_or(""),
            if control { 200 } else { usize::MAX },
        );
        if !control
            && (name.is_empty() || matches!(role, "generic" | "group" | "section" | "RootWebArea"))
        {
            return None;
        }
        let link = (role == "link")
            .then(|| property(node, "url").as_str())
            .flatten();
        let reference = if control {
            let mut hasher = DefaultHasher::new();
            (document, id, role, &name, link).hash(&mut hasher);
            format!("@{:08x}", hasher.finish() as u32)
        } else {
            String::new()
        };
        let mut flags = Vec::new();
        if let Some(url) = link.and_then(public_url) {
            flags.push(url);
        }
        for key in [
            "disabled", "readonly", "required", "focused", "selected", "checked", "pressed",
            "expanded",
        ] {
            match property(node, key) {
                Value::Bool(true) => flags.push(key.to_owned()),
                Value::String(s) if s == "true" => flags.push(key.to_owned()),
                Value::String(s) if s == "mixed" => flags.push("mixed".into()),
                Value::Bool(false) if key == "expanded" => flags.push("collapsed".into()),
                Value::String(s) if key == "checked" && s == "false" => {
                    flags.push("unchecked".into())
                }
                _ => {}
            }
        }
        if let Some(value) = node["value"]["value"].as_str().filter(|s| !s.is_empty()) {
            if editable {
                flags.push("filled".into());
            } else if role == "combobox" {
                flags.push(short_text(value, 100));
            }
        }
        Some(Self {
            id,
            role: role.into(),
            name,
            reference,
            flags,
            editable,
        })
    }

    pub fn flagged(&self, flag: &str) -> bool {
        self.flags.iter().any(|f| f == flag)
    }

    fn line(&self) -> String {
        if self.role == "StaticText" {
            return self.name.clone();
        }
        let mut out = String::new();
        if !self.reference.is_empty() {
            out.push_str(&self.reference);
            out.push(' ');
        }
        out.push_str(&self.role);
        if !self.name.is_empty() {
            out.push(' ');
            out.push_str(&self.name);
        }
        if !self.flags.is_empty() {
            out.push_str(" [");
            out.push_str(&self.flags.join(", "));
            out.push(']');
        }
        out
    }
}

fn split_line(line: String) -> Vec<String> {
    if line.len() <= 2400 {
        return vec![line];
    }
    let mut lines = Vec::new();
    let mut rest = line.as_str();
    while rest.len() > 2400 {
        let mut end = 2400;
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        if let Some(space) = rest[..end].rfind(' ').filter(|at| *at > 1200) {
            end = space;
        }
        lines.push(rest[..end].to_owned());
        rest = rest[end..].trim_start();
    }
    if !rest.is_empty() {
        lines.push(rest.to_owned());
    }
    lines
}

impl View {
    pub async fn read(cdp: &mut Cdp) -> Result<Self> {
        let doc = cdp.ensure_web_page().await?;
        let tree = cdp.page("Accessibility.getFullAXTree", json!({})).await?;
        Self::from_tree(&tree, &doc)
    }

    fn from_tree(tree: &Value, doc: &str) -> Result<Self> {
        let raw = tree["nodes"]
            .as_array()
            .context("Brave did not return a page tree")?;
        let index: std::collections::HashMap<_, _> = raw
            .iter()
            .filter_map(|v| Some((v["nodeId"].as_str()?, v)))
            .collect();
        let mut stack = raw
            .first()
            .map(|item| (item, false))
            .into_iter()
            .collect::<Vec<_>>();
        let mut nodes = vec![];
        let mut seen = std::collections::HashSet::new();
        while let Some((item, named_parent)) = stack.pop() {
            let Some(id) = item["nodeId"].as_str() else {
                continue;
            };
            if !seen.insert(id) {
                continue;
            }
            let node = Node::from_ax(item, doc);
            let skip_children = node.as_ref().is_some_and(|n| n.editable);
            let named = named_parent
                || node.as_ref().is_some_and(|n| {
                    matches!(
                        n.role.as_str(),
                        "button" | "heading" | "option" | "link" | "tab"
                    ) && !n.name.is_empty()
                });
            if let Some(node) = node
                && (!named_parent || !node.reference.is_empty())
            {
                nodes.push(node);
            }
            if !skip_children && let Some(children) = item["childIds"].as_array() {
                for child in children.iter().rev() {
                    if let Some(n) = child.as_str().and_then(|id| index.get(id)) {
                        stack.push((*n, named));
                    }
                }
            }
        }
        Ok(Self { nodes })
    }

    pub fn resolve(&self, target: &str) -> Result<&Node> {
        let target = target.trim();
        ensure!(
            !target.is_empty(),
            "Specify a control reference or a visible label"
        );
        let mut matches = self.nodes.iter().filter(|n| {
            !n.reference.is_empty()
                && if target.starts_with('@') {
                    n.reference.eq_ignore_ascii_case(target)
                } else {
                    n.name.to_lowercase() == target.to_lowercase()
                }
        });
        let node = matches.next().context(
            "Control changed or not found. Take a fresh snapshot and use its @reference.",
        )?;
        if matches.next().is_some() {
            bail!("More than one matching control. Use its unique @reference from snapshot.")
        }
        ensure!(!node.flagged("disabled"), "This control is disabled");
        Ok(node)
    }

    pub fn contains(&self, text: &str) -> bool {
        let text = text.to_lowercase();
        self.nodes
            .iter()
            .any(|node| node.name.to_lowercase().contains(&text))
    }

    pub fn render(&self, filter: &str, offset: usize, controls: bool, budget: usize) -> String {
        let filter = filter.to_lowercase();
        let mut lines = self
            .nodes
            .iter()
            .filter(|n| !controls || !n.reference.is_empty())
            .map(Node::line)
            .flat_map(split_line)
            .filter(|s| filter.is_empty() || s.to_lowercase().contains(&filter))
            .skip(offset);
        let mut out = String::new();
        for (count, line) in (&mut lines).enumerate() {
            if out.len() + line.len() > budget && count > 0 {
                out.push_str(&format!(
                    "More available. Use snapshot with offset {}.",
                    offset + count
                ));
                break;
            }
            out.push_str(&line);
            out.push('\n');
        }
        if out.is_empty() {
            return "No matching page content. Try a screenshot or wait for the page.".into();
        }
        out.trim_end().to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> Value {
        json!({"nodes":[
            {"nodeId":"a","role":{"value":"RootWebArea"},"childIds":["b","c","d"]},
            {"nodeId":"d","role":{"value":"button"},"name":{"value":"Run"},"backendDOMNodeId":5},
            {"nodeId":"b","role":{"value":"textbox"},"name":{"value":"Your key"},"backendDOMNodeId":2,"value":{"value":"private"},"childIds":["e"]},
            {"nodeId":"c","role":{"value":"button"},"name":{"value":"Run"},"backendDOMNodeId":4},
            {"nodeId":"e","role":{"value":"StaticText"},"name":{"value":"private"}}
        ]})
    }

    #[test]
    fn linked_headings_and_long_text_are_readable() {
        let body = "🍊abc ".repeat(3400) + "last paragraph";
        let data = json!({"nodes":[
            {"nodeId":"a","role":{"value":"RootWebArea"},"childIds":["b","c"]},
            {"nodeId":"b","role":{"value":"heading"},"name":{"value":"Next"},"childIds":["d"]},
            {"nodeId":"c","role":{"value":"StaticText"},"name":{"value":body}},
            {"nodeId":"d","role":{"value":"link"},"name":{"value":"Next"},"backendDOMNodeId":10,
             "properties":[{"name":"url","value":{"value":"https://example.org/results?code=private#fragment"}}]}
        ]});
        let view = View::from_tree(&data, "one").unwrap();
        let first = view.render("", 0, false, 16000);
        assert!(first.contains("https://example.org/results]"));
        assert!(!first.contains("private"));
        assert_eq!(view.resolve("Next").unwrap().id, 10);
        let offset = first
            .split_once("with offset ")
            .unwrap()
            .1
            .trim_end_matches('.')
            .parse()
            .unwrap();
        assert!(
            view.render("", offset, false, 16000)
                .contains("last paragraph")
        );
        assert!(
            view.render("last paragraph", 0, false, 4800)
                .contains("last paragraph")
        );
    }

    #[test]
    fn refs_order_and_redaction() {
        let view = View::from_tree(&tree(), "one").unwrap();
        let rendered = view.render("", 0, false, 5000);
        assert!(!rendered.contains("private"));
        assert!(
            rendered
                .lines()
                .next()
                .unwrap()
                .contains("Your key [filled]")
        );
        assert!(view.resolve("run").is_err());
        let first = &view.nodes[1].reference;
        assert_eq!(view.resolve(first).unwrap().id, 4);
        assert!(
            View::from_tree(&tree(), "two")
                .unwrap()
                .resolve(first)
                .is_err()
        );
        assert!(view.render("run", 0, false, 10).contains("offset 1"));
        assert_eq!(view.render("run", 1, true, 5000).lines().count(), 1);
    }
}
