//! The process an agent starts: speaks MCP on stdio and forwards each call to the running app.
//! It holds no state, so the app can be restarted without restarting the agent.

use std::path::Path;
use std::time::Duration;

use daw_core::{APP_ID, APP_NAME};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
    ToolAnnotations,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt};
use serde_json::{Value, json};

use crate::endpoint;
use crate::tools::TOOLS;
use crate::wire::{self, PROTOCOL_VERSION, Request, ToolResult};

/// Longest a single command may run (rendering is the slow one).
const ANSWER_TIMEOUT: Duration = Duration::from_secs(180);

/// Command-line flag that makes the app's executable run as the bridge.
pub const FLAG: &str = "--mcp";

/// Configuration entry that connects an MCP client to this executable.
pub fn client_config() -> String {
    let executable = std::env::current_exe().unwrap_or_default();
    let server = json!({ "command": executable, "args": [FLAG] });
    format!("{:#}", json!({ "mcpServers": { APP_ID: server } }))
}

struct Bridge;

/// Serve MCP on stdio until the agent disconnects; returns the process exit code.
pub fn run() -> i32 {
    let served = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .map_err(|e| e.to_string())
        .and_then(|runtime| {
            runtime.block_on(async {
                let service = Bridge
                    .serve(rmcp::transport::stdio())
                    .await
                    .map_err(|e| e.to_string())?;
                service.waiting().await.map_err(|e| e.to_string())
            })
        });
    match served {
        Ok(_) => 0,
        Err(err) => {
            eprintln!("{APP_NAME} agent connection failed: {err}");
            1
        }
    }
}

/// Run one tool in the most recently started app listening in `dir`.
pub fn call(dir: &Path, tool: &str, arguments: Value) -> ToolResult {
    let stream = endpoint::connect(dir).ok_or_else(|| {
        format!(
            "{APP_NAME} is not reachable. Ask the user to open it and turn on agent control in \
             Settings > General, then try again."
        )
    })?;
    let _ = stream.set_read_timeout(Some(ANSWER_TIMEOUT));
    let request = Request {
        protocol: PROTOCOL_VERSION,
        tool: tool.to_string(),
        arguments,
    };
    wire::send(&stream, &request)
        .and_then(|()| wire::receive::<ToolResult>(&stream))
        .unwrap_or_else(|e| Err(format!("Lost the connection to {APP_NAME}: {e}").into()))
}

fn instructions() -> String {
    format!(
        "Controls the project open in {APP_NAME}, a music production app. The user sees and hears \
         every change immediately.\n\
         - Start with project_get; it returns the ids other tools need. Fields at their default \
         are left out.\n\
         - Positions and lengths are in beats from the start of the project (0 = bar 1).\n\
         - Plugins can have thousands of parameters: use params_inspect for an overview, \
         params_find to search, then params_set.\n\
         - Every editing call is one undo step and applies completely or not at all; prefer one \
         call with several edits.\n\
         - Check audible results with render_analyze.\n\
         - Only the user can save the project."
    )
}

impl ServerHandler for Bridge {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(
                Implementation::new(APP_ID, env!("CARGO_PKG_VERSION")).with_title(APP_NAME),
            )
            .with_instructions(instructions())
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let tools = TOOLS.iter().map(|spec| {
            let annotations = ToolAnnotations::new()
                .read_only(spec.read_only)
                .destructive(!spec.read_only)
                .open_world(false);
            Tool::new(spec.name, spec.description, (spec.schema)()).with_annotations(annotations)
        });
        Ok(ListToolsResult::with_all_items(tools.collect()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let result = tokio::task::spawn_blocking(move || {
            let dir = endpoint::default_dir().map_err(|e| e.to_string())?;
            let arguments = Value::Object(request.arguments.unwrap_or_default());
            call(&dir, &request.name, arguments)
        })
        .await
        .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;

        Ok(match result {
            // Text only: sending the same data again as structured content doubles its cost.
            Ok(value) => CallToolResult::success(vec![ContentBlock::text(value.to_string())]),
            Err(err) => CallToolResult::error(vec![ContentBlock::text(err.0)]),
        }
        .into())
    }
}
