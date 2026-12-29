use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand};
use rmcp::model::{JsonObject, Tool, ToolAnnotations};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Args, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Empty {}

#[derive(Args, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Tabs {
    pub filter: Option<String>,
}

#[derive(Args, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Open {
    pub url: String,
    #[arg(long)]
    #[serde(default)]
    pub foreground: bool,
}

#[derive(Args, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub tab: String,
}

#[derive(Args, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub tab: String,
    pub filter: Option<String>,
    #[arg(long, default_value_t = 0)]
    #[serde(default)]
    pub offset: usize,
    #[arg(long)]
    #[serde(default)]
    pub controls: bool,
}

#[derive(Args, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Navigate {
    pub tab: String,
    pub destination: String,
}

#[derive(Args, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Click {
    pub tab: String,
    pub target: String,
    #[arg(long)]
    #[schemars(description = "click (default), hover, double or right")]
    pub mode: Option<String>,
}

#[derive(Args, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Drag {
    pub tab: String,
    pub from: String,
    pub to: String,
}

#[derive(Args, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Fill {
    pub tab: String,
    pub target: String,
    #[arg(allow_hyphen_values = true)]
    pub text: String,
    #[arg(long)]
    #[serde(default)]
    pub submit: bool,
}

#[derive(Args, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TypeText {
    pub tab: String,
    #[arg(allow_hyphen_values = true)]
    pub text: String,
}

#[derive(Args, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Select {
    pub tab: String,
    pub target: String,
    pub option: String,
}

#[derive(Args, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Press {
    pub tab: String,
    pub key: String,
}

#[derive(Args, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Scroll {
    pub tab: String,
    pub direction: String,
    pub pixels: Option<u32>,
    #[arg(long)]
    pub at: Option<String>,
}

#[derive(Args, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Wait {
    pub tab: String,
    pub text: String,
    #[arg(long)]
    pub timeout_ms: Option<u64>,
}

macro_rules! browser_tools {
    ($($variant:ident($args:ty) = $name:literal, $read:literal, $desc:literal;)*) => {
        #[derive(Debug, Subcommand, Serialize, Deserialize)]
        pub enum Action {
            $(#[command(name = $name, about = $desc)]
            #[serde(rename = $name)]
            $variant($args),)*
        }

        impl Action {
            pub fn tools() -> Vec<Tool> {
                vec![$(
                    Tool::new($name, $desc, JsonObject::new())
                        .with_input_schema::<$args>()
                        .with_annotations(ToolAnnotations::new().read_only($read).open_world(true))
                ),*]
            }

            pub fn from_mcp(name: &str, arguments: JsonObject) -> Result<Self> {
                let value = Value::Object(arguments);
                match name {
                    $($name => Ok(Self::$variant(serde_json::from_value(value).context(concat!("Invalid ", $name, " arguments"))?)),)*
                    _ => bail!("Unknown Brave tool {name}"),
                }
            }
        }
    };
}

browser_tools! {
    Status(Empty) = "status", true, "Check the user's running Brave without reading pages or changing tabs.";
    Tabs(Tabs) = "tabs", true, "Find tabs in the user's signed-in Brave. Starts Brave with its saved profile if closed. Filter by site, title, ID or active.";
    Open(Open) = "open", false, "Open a URL in a new Brave tab and return its snapshot. Use foreground to show it. Starts the configured Brave app if closed.";
    Snapshot(Snapshot) = "snapshot", true, "Read a Brave tab by ID or 'active'. Returns @references for controls. Optionally filter by text, show controls only or continue at a line offset.";
    Click(Click) = "click", false, "Click a control by @reference, exact label or x,y in CSS pixels. Also supports hover, double and right. Returns a fresh view.";
    Fill(Fill) = "fill", false, "Replace a field by @reference or exact label. Use empty text to clear. Set submit only to press Enter after filling.";
    Press(Press) = "press", false, "Press a key in the tab, e.g. Enter, Tab, Escape, ArrowDown, Shift+Tab or Control+a.";
    Type(TypeText) = "type", false, "Insert text at the current caret in a focused editor. Use fill to replace a field.";
    Select(Select) = "select", false, "Choose an option by its exact visible label in a native drop-down. Use click for custom menus.";
    Scroll(Scroll) = "scroll", false, "Scroll up, down, left or right by pixels. Set at to x,y over a nested scroll area.";
    Wait(Wait) = "wait", true, "Wait for page text or a control label and return a snapshot. Default 8 seconds, maximum 30 seconds.";
    Screenshot(Target) = "screenshot", true, "See the current Brave tab viewport, including canvases and frames. Click with x,y using the reported CSS size.";
    Drag(Drag) = "drag", false, "Drag between two visible @references, labels or x,y positions in a Brave tab.";
    Navigate(Navigate) = "navigate", false, "In an existing tab go to an HTTP(S) URL, back, forward or reload. Use open to preserve a user's tab.";
    Focus(Target) = "focus", false, "Bring a Brave tab to the foreground when the user wants to see it.";
    Close(Target) = "close", false, "Close a tab opened for this task or explicitly requested by the user. Never close unrelated tabs.";
}

impl Action {
    pub fn tab(&self) -> Option<&str> {
        Some(match self {
            Self::Status(_) | Self::Tabs(_) | Self::Open(_) => return None,
            Self::Snapshot(a) => &a.tab,
            Self::Click(a) => &a.tab,
            Self::Fill(a) => &a.tab,
            Self::Select(a) => &a.tab,
            Self::Type(a) => &a.tab,
            Self::Press(a) => &a.tab,
            Self::Drag(a) => &a.tab,
            Self::Scroll(a) => &a.tab,
            Self::Wait(a) => &a.tab,
            Self::Navigate(a) => &a.tab,
            Self::Screenshot(a) | Self::Focus(a) | Self::Close(a) => &a.tab,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn catalog_and_dispatch_agree() {
        for tool in Action::tools() {
            assert_eq!(tool.input_schema["type"], "object");
            let mut data = JsonObject::new();
            if let Some(keys) = tool.input_schema.get("required").and_then(Value::as_array) {
                for key in keys {
                    data.insert(key.as_str().unwrap().to_string(), json!("test"));
                }
            }
            Action::from_mcp(&tool.name, data).unwrap();
        }
        assert!(Action::from_mcp("eval", JsonObject::new()).is_err());
        assert!(
            Action::from_mcp("status", json!({"extra":true}).as_object().unwrap().clone()).is_err()
        );
    }
}
