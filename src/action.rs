use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Subcommand};
use rmcp::model::{JsonObject, Tool, ToolAnnotations};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MAX_BATCH_STEPS: usize = 20;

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
            pub fn from_op(op: &str, arguments: JsonObject) -> Result<Self> {
                let value = Value::Object(arguments);
                match op {
                    $($name => Ok(Self::$variant(serde_json::from_value(value).context(concat!("Invalid ", $name, " arguments"))?)),)*
                    _ => bail!("Unknown Brave operation {op}"),
                }
            }
        }
    };
}

#[derive(Debug, Deserialize, JsonSchema)]
#[allow(dead_code)]
struct InspectSchema {
    #[schemars(description = "Read-only op: status, tabs, snapshot, wait, or screenshot")]
    op: String,
    #[schemars(description = "Tab ID or 'active' (required for snapshot, wait, screenshot)")]
    tab: Option<String>,
    #[schemars(description = "Filter text (tabs, snapshot)")]
    filter: Option<String>,
    #[schemars(description = "Line offset for pagination (snapshot)")]
    offset: Option<usize>,
    #[schemars(description = "Return interactive controls only (snapshot)")]
    controls: Option<bool>,
    #[schemars(description = "Text or control label to wait for (wait)")]
    text: Option<String>,
    #[schemars(description = "Timeout in ms, max 30000 (wait)")]
    timeout_ms: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[allow(dead_code)]
struct ActStepSchema {
    #[schemars(
        description = "Op: open, navigate, click, fill, type, select, press, scroll, drag, focus, close, wait, snapshot, or screenshot"
    )]
    op: String,
    #[schemars(
        description = "Tab ID, 'active', or 'last' (omitted in batch carries over previous/opened tab)"
    )]
    tab: Option<String>,
    url: Option<String>,
    foreground: Option<bool>,
    destination: Option<String>,
    target: Option<String>,
    #[schemars(description = "click (default), hover, double, or right")]
    mode: Option<String>,
    text: Option<String>,
    submit: Option<bool>,
    option: Option<String>,
    key: Option<String>,
    direction: Option<String>,
    pixels: Option<u32>,
    at: Option<String>,
    from: Option<String>,
    to: Option<String>,
    filter: Option<String>,
    offset: Option<usize>,
    controls: Option<bool>,
    timeout_ms: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[allow(dead_code)]
struct ActSchema {
    #[schemars(
        description = "Batch of sequential steps (max 20) executed in one round-trip; carries tab ID forward from open/prior steps"
    )]
    steps: Option<Vec<ActStepSchema>>,
    #[schemars(
        description = "Single-step op (when steps is omitted): open, navigate, click, fill, type, select, press, scroll, drag, focus, close"
    )]
    op: Option<String>,
    tab: Option<String>,
    url: Option<String>,
    foreground: Option<bool>,
    destination: Option<String>,
    target: Option<String>,
    mode: Option<String>,
    text: Option<String>,
    submit: Option<bool>,
    option: Option<String>,
    key: Option<String>,
    direction: Option<String>,
    pixels: Option<u32>,
    at: Option<String>,
    from: Option<String>,
    to: Option<String>,
}

pub const INSPECT_OPS: &[&str] = &["status", "tabs", "snapshot", "wait", "screenshot"];
pub const ACT_OPS: &[&str] = &[
    "open",
    "navigate",
    "click",
    "fill",
    "type",
    "select",
    "press",
    "scroll",
    "drag",
    "focus",
    "close",
    "wait",
    "snapshot",
    "screenshot",
];

#[derive(Debug)]
pub struct McpStep {
    pub op: String,
    pub args: JsonObject,
}

impl McpStep {
    pub fn into_action(mut self, inherited_tab: Option<&str>) -> Result<Action> {
        let needs_tab = !matches!(self.op.as_str(), "status" | "tabs" | "open");
        if needs_tab {
            let is_last = self.args.get("tab").and_then(Value::as_str) == Some("last");
            if (!self.args.contains_key("tab") || is_last)
                && let Some(tab) = inherited_tab
            {
                self.args.insert("tab".into(), Value::String(tab.into()));
            }
        }
        Action::from_op(&self.op, self.args)
    }
}

pub enum McpCall {
    Inspect(Action),
    Act(Vec<McpStep>),
}

impl Action {
    pub fn tools() -> Vec<Tool> {
        vec![
            Tool::new(
                "inspect",
                "Read-only Brave inspection: op=status|tabs|snapshot|wait|screenshot. Use tabs or snapshot(tab='active') first; snapshot returns @refs for controls.",
                JsonObject::new(),
            )
            .with_input_schema::<InspectSchema>()
            .with_annotations(
                ToolAnnotations::new()
                    .read_only(true)
                    .idempotent(true)
                    .open_world(true),
            ),
            Tool::new(
                "act",
                "Mutate or run batched Brave steps in one call: pass a single op (open|navigate|click|fill|type|select|press|scroll|drag|focus|close) or steps:[...] (max 20; also accepts inline wait|snapshot|screenshot). Tab ID carries forward from open/prior steps.",
                JsonObject::new(),
            )
            .with_input_schema::<ActSchema>()
            .with_annotations(
                ToolAnnotations::new()
                    .read_only(false)
                    .destructive(true)
                    .open_world(true),
            ),
        ]
    }

    pub fn parse_mcp(name: &str, mut arguments: JsonObject) -> Result<McpCall> {
        match name {
            "inspect" => {
                let op = arguments
                    .remove("op")
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .context("inspect requires `op` (status|tabs|snapshot|wait|screenshot)")?;
                ensure!(
                    INSPECT_OPS.contains(&op.as_str()),
                    "inspect does not support op `{op}`; use `act` for mutating operations"
                );
                Ok(McpCall::Inspect(Self::from_op(&op, arguments)?))
            }
            "act" => {
                if let Some(steps_val) = arguments.remove("steps") {
                    ensure!(
                        arguments.is_empty(),
                        "act with `steps` does not accept top-level step fields"
                    );
                    let arr = steps_val
                        .as_array()
                        .context("act `steps` must be an array of step objects")?;
                    ensure!(!arr.is_empty(), "act `steps` cannot be empty");
                    ensure!(
                        arr.len() <= MAX_BATCH_STEPS,
                        "act `steps` exceeds maximum of {MAX_BATCH_STEPS}"
                    );
                    let mut steps = Vec::with_capacity(arr.len());
                    for (idx, item) in arr.iter().enumerate() {
                        let mut obj = item
                            .as_object()
                            .cloned()
                            .with_context(|| format!("step {} must be an object", idx + 1))?;
                        let op = obj
                            .remove("op")
                            .and_then(|v| v.as_str().map(str::to_owned))
                            .with_context(|| format!("step {} requires `op`", idx + 1))?;
                        ensure!(
                            ACT_OPS.contains(&op.as_str()),
                            "step {} has unknown op `{op}`",
                            idx + 1
                        );
                        steps.push(McpStep { op, args: obj });
                    }
                    Ok(McpCall::Act(steps))
                } else {
                    let op = arguments
                        .remove("op")
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .context("act requires `op` or `steps`")?;
                    ensure!(
                        ACT_OPS.contains(&op.as_str()),
                        "act does not support op `{op}`"
                    );
                    Ok(McpCall::Act(vec![McpStep {
                        op,
                        args: arguments,
                    }]))
                }
            }
            _ => bail!("Unknown Brave tool {name}; use `inspect` or `act`"),
        }
    }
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
    fn catalog_exposes_two_annotated_tools_and_dispatches_all_ops() {
        let tools = Action::tools();
        assert_eq!(tools.len(), 2);
        let inspect = tools.iter().find(|t| t.name == "inspect").unwrap();
        let act = tools.iter().find(|t| t.name == "act").unwrap();
        assert_eq!(
            inspect.annotations.as_ref().unwrap().read_only_hint,
            Some(true)
        );
        assert_eq!(
            inspect.annotations.as_ref().unwrap().idempotent_hint,
            Some(true)
        );
        assert_eq!(
            act.annotations.as_ref().unwrap().read_only_hint,
            Some(false)
        );
        assert_eq!(
            act.annotations.as_ref().unwrap().destructive_hint,
            Some(true)
        );

        // Every inspect op
        for args in [
            json!({"op":"status"}),
            json!({"op":"tabs"}),
            json!({"op":"snapshot","tab":"active","controls":true}),
            json!({"op":"wait","tab":"12345678","text":"ok"}),
            json!({"op":"screenshot","tab":"active"}),
        ] {
            let call = Action::parse_mcp("inspect", args.as_object().unwrap().clone()).unwrap();
            assert!(matches!(call, McpCall::Inspect(_)));
        }
        // Mutating op rejected by inspect
        assert!(
            Action::parse_mcp(
                "inspect",
                json!({"op":"click","tab":"a","target":"b"})
                    .as_object()
                    .unwrap()
                    .clone()
            )
            .is_err()
        );
        // Every mutating op via act
        for args in [
            json!({"op":"open","url":"https://example.com"}),
            json!({"op":"navigate","tab":"12345678","destination":"reload"}),
            json!({"op":"click","tab":"12345678","target":"@1"}),
            json!({"op":"fill","tab":"12345678","target":"@1","text":"hi"}),
            json!({"op":"type","tab":"12345678","text":"hi"}),
            json!({"op":"select","tab":"12345678","target":"@1","option":"a"}),
            json!({"op":"press","tab":"12345678","key":"Enter"}),
            json!({"op":"scroll","tab":"12345678","direction":"down"}),
            json!({"op":"drag","tab":"12345678","from":"@1","to":"@2"}),
            json!({"op":"focus","tab":"12345678"}),
            json!({"op":"close","tab":"12345678"}),
        ] {
            let McpCall::Act(mut steps) =
                Action::parse_mcp("act", args.as_object().unwrap().clone()).unwrap()
            else {
                panic!("expected act");
            };
            steps.pop().unwrap().into_action(None).unwrap();
        }
        // Batch with implicit tab carryover
        let McpCall::Act(steps) = Action::parse_mcp(
            "act",
            json!({
                "steps": [
                    {"op":"open","url":"https://example.com"},
                    {"op":"wait","text":"Ready"},
                    {"op":"click","target":"@1"}
                ]
            })
            .as_object()
            .unwrap()
            .clone(),
        )
        .unwrap() else {
            panic!("expected act batch");
        };
        assert_eq!(steps.len(), 3);
        let mut iter = steps.into_iter();
        iter.next().unwrap().into_action(None).unwrap();
        let wait_action = iter.next().unwrap().into_action(Some("deadbeef")).unwrap();
        assert_eq!(wait_action.tab(), Some("deadbeef"));
        let click_action = iter.next().unwrap().into_action(Some("deadbeef")).unwrap();
        assert_eq!(click_action.tab(), Some("deadbeef"));

        // Reject unknown tool & unknown field
        assert!(Action::parse_mcp("eval", JsonObject::new()).is_err());
        assert!(
            Action::parse_mcp(
                "inspect",
                json!({"op":"status","extra":true})
                    .as_object()
                    .unwrap()
                    .clone()
            )
            .is_err()
        );
    }
}
