use crate::{action::Action, service};
use anyhow::Result;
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
            let action = Action::from_mcp(&req.name, req.arguments.unwrap_or_default())?;
            let _guard = self.serial.lock().await;
            service::execute(self.port, action).await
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
