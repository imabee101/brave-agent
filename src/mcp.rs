use crate::{
    action::{Action, McpCall, McpStep},
    browser::Reply,
    service,
};
use anyhow::{Context, Result};
use rmcp::{
    ErrorData, RoleServer, ServerHandler, ServiceExt,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
        ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
    },
    service::RequestContext,
    transport::stdio,
};
use tokio::sync::Mutex;

struct Brave {
    port: u16,
    tools: Vec<Tool>,
    serial: Mutex<()>,
}

fn extract_tab_id(text: &str) -> Option<String> {
    let id = text.split_once("Tab ")?.1.split_whitespace().next()?;
    (id.len() == 8 && id.bytes().all(|b| b.is_ascii_hexdigit())).then(|| id.to_string())
}

async fn run_batch(port: u16, steps: Vec<McpStep>) -> Result<Reply> {
    let total = steps.len();
    if total == 1 {
        let step = steps.into_iter().next().unwrap();
        let action = step.into_action(None)?;
        return service::execute(port, action).await;
    }

    let mut current_tab: Option<String> = None;
    let mut summary = Vec::with_capacity(total);
    let mut last_reply: Option<Reply> = None;

    for (idx, step) in steps.into_iter().enumerate() {
        let step_num = idx + 1;
        let op = step.op.clone();
        let action = step
            .into_action(current_tab.as_deref())
            .with_context(|| format!("Step {step_num}/{total} ({op}) invalid"))?;
        if let Some(tab) = action.tab()
            && tab != "active"
        {
            current_tab = Some(tab.to_string());
        }
        let reply = service::execute(port, action).await.with_context(|| {
            if summary.is_empty() {
                format!("Step {step_num}/{total} ({op}) failed")
            } else {
                format!(
                    "Step {step_num}/{total} ({op}) failed after [{}]",
                    summary.join(", ")
                )
            }
        })?;
        if let Some(id) = extract_tab_id(&reply.text) {
            current_tab = Some(id.clone());
            if op == "open" {
                summary.push(format!("{step_num}/{total} open -> {id}"));
            } else if step_num < total {
                summary.push(format!("{step_num}/{total} {op} ok"));
            }
        } else if step_num < total {
            summary.push(format!("{step_num}/{total} {op} ok"));
        }
        last_reply = Some(reply);
    }

    let mut final_reply = last_reply.expect("non-empty batch");
    if !summary.is_empty() {
        final_reply.text = format!(
            "Batch steps: {}\n\n{}",
            summary.join(" | "),
            final_reply.text
        );
    }
    Ok(final_reply)
}

impl ServerHandler for Brave {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "brave_browser",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(include_str!("../routing.md").trim())
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tools.iter().find(|tool| tool.name == name).cloned()
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.tools.clone()))
    }

    async fn call_tool(
        &self,
        req: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let result = async {
            let call = Action::parse_mcp(&req.name, req.arguments.unwrap_or_default())?;
            let _guard = self.serial.lock().await;
            match call {
                McpCall::Inspect(action) => service::execute(self.port, action).await,
                McpCall::Act(steps) => run_batch(self.port, steps).await,
            }
        }
        .await;
        Ok(match result {
            Ok(reply) => {
                let mut blocks = vec![ContentBlock::text(reply.text)];
                if let Some(data) = reply.png {
                    blocks.push(ContentBlock::image(data, "image/png"));
                }
                CallToolResult::success(blocks)
            }
            Err(e) => CallToolResult::error(vec![ContentBlock::text(format!("{e:#}"))]),
        }
        .into())
    }
}

pub async fn serve(port: u16) -> Result<()> {
    let server = Brave {
        port,
        tools: Action::tools(),
        serial: Mutex::new(()),
    };
    server.serve(stdio()).await?.waiting().await?;
    Ok(())
}
