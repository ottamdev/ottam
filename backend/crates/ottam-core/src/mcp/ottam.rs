//! Ottam's own tools, on the proxy's reserved `ottam` path. Every
//! session is given it, with or without user servers.
//!
//! This path only translates: it names the calling session from the
//! validated token, turns a call into an orchestration command, and words
//! the outcome for the agent. Whether the caller may do it is the
//! [`Orchestrator`]'s to decide; see `docs/architecture/backend/mcp.md`
//! § Delegation.
//!
//! Every call returns at once. A delegated child's report reaches its parent
//! later, as a note, so no tool waits on a child and no harness's tool
//! timeout applies.

use super::proxy::McpEndpoint;
use super::tokens::McpCaller;
use crate::orchestration::{
    AgentCaller, ChildListing, ChildName, ChildState, ChildStop, Delegate, DelegateTarget,
    DelegationTargets, Delivery, Orchestrator, ReadHistory, ReadToolCall, Refusal, RemovedWorktree,
    Role,
};
use futures::future::BoxFuture;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ListToolsResult,
    PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer};
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// The path name, which no user server may take.
pub(crate) const OTTAM_ROUTE: &str = "ottam";

const DELEGATE: &str = "delegate";
const MESSAGE_CHILD: &str = "message_child";
const LIST_CHILDREN: &str = "list_children";
const STOP_CHILD: &str = "stop_child";
const REMOVE_CHILD_WORKTREE: &str = "remove_child_worktree";
const MESSAGE_PARENT: &str = "message_parent";
const GET_SESSION_MESSAGES: &str = "get_session_messages";
const GET_SESSION_TOOLCALL_OUTPUT: &str = "get_session_toolcall_output";
const GET_CONVERSATION_INFO: &str = "get_conversation_info";

/// The calling session as orchestration knows it. A shared token's caller
/// must be [`McpCaller::attributed`] first, so it names the call's session.
pub(crate) fn agent_caller(caller: &McpCaller) -> AgentCaller {
    AgentCaller {
        workspace_id: caller.workspace_id.clone(),
        conversation_id: caller.conversation_id.clone(),
        agent_id: caller.agent_id.clone(),
        session_id: caller.session_id.clone(),
    }
}

pub(crate) struct OttamEndpoint {
    tools: Arc<dyn Orchestrator>,
}

impl OttamEndpoint {
    pub(crate) fn new(tools: Arc<dyn Orchestrator>) -> Self {
        Self { tools }
    }

    /// A malformed call to a tool the caller's role may not use is refused
    /// for the role, as a well-formed one is, not for its arguments.
    async fn argument_error(&self, caller: &AgentCaller, tool: &str, error: String) -> String {
        let refusal = match tool {
            DELEGATE | MESSAGE_CHILD | STOP_CHILD | REMOVE_CHILD_WORKTREE => {
                Refusal::child_cannot_delegate()
            }
            MESSAGE_PARENT => Refusal::not_delegated(),
            _ => return error,
        };
        let refused_role = if tool == MESSAGE_PARENT {
            Role::Parent
        } else {
            Role::Child
        };
        if self.tools.role(caller).await == refused_role {
            refusal.message
        } else {
            error
        }
    }
}

fn schema(value: Value) -> Arc<Map<String, Value>> {
    match value {
        Value::Object(map) => Arc::new(map),
        _ => Arc::new(Map::new()),
    }
}

/// What tells Claude these tools from its own agent tools, which the
/// descriptions repeat where a model might reach for those instead.
const NOT_PEERS: &str = "Delegated agents are Ottam conversations: your own agent and \
                         messaging tools (such as SendMessage and ListAgents) cannot reach \
                         them, and anything sent that way bypasses Ottam.";

/// The history tools and the conversation's own details, which parents and
/// children are both offered.
fn history_tools(for_child: bool) -> Vec<Tool> {
    let conversation = if for_child {
        "The conversation to read: your parent's by default, or your own by its id."
    } else {
        "The conversation to read: your own by default, or a delegated agent's id from \
         list_children, or its task title or agent name when only one has it."
    };
    vec![
        Tool::new(
            GET_CONVERSATION_INFO,
            "Describe the Ottam conversation you are running in: its id, title and \
             working folder; your agent, model and mode; the agents earlier turns ran \
             on; delegating and delegated agents; and token usage, per turn and how full \
             your context is, as the agent reported them.",
            schema(json!({"type": "object", "properties": {}})),
        ),
        Tool::new(
            GET_SESSION_MESSAGES,
            "Read a page of a conversation's history: the user's and agents' messages, \
             messages between delegating and delegated agents, and tool calls with their \
             call ids. Newest entries come first in the reading; long entries are cut \
             at 2,000 characters, and a page of one entry shows up to 64,000. Pass the \
             `before` it names to read further back.",
            schema(json!({
                "type": "object",
                "properties": {
                    "conversation": {"type": "string", "description": conversation},
                    "before": {"type": "integer", "description": "Read entries older than this position, as the previous page named."},
                    "limit": {"type": "integer", "description": "Entries to read, 1 to 50; 20 by default."}
                },
                "required": []
            })),
        ),
        Tool::new(
            GET_SESSION_TOOLCALL_OUTPUT,
            "Read one tool call's input, the contents of a file change it made, and its \
             output from a conversation's history, in pages of up to 16,000 bytes that \
             end on a whole character. Take the call id from get_session_messages.",
            schema(json!({
                "type": "object",
                "properties": {
                    "conversation": {"type": "string", "description": conversation},
                    "tool_call_id": {"type": "string", "description": "The call id get_session_messages shows."},
                    "offset": {"type": "integer", "description": "Where to continue the output, as the previous page named."}
                },
                "required": ["tool_call_id"]
            })),
        ),
    ]
}

/// The tools a parent is offered. Kept short: their definitions ride along
/// on every model request.
fn parent_tools(targets: &DelegationTargets) -> Vec<Tool> {
    let agent_description = if targets.named.is_empty() {
        "A named agent, which the user sets up with its own instructions, model \
         and mode. None exist yet."
            .to_owned()
    } else {
        format!(
            "A named agent, which the user set up with its own instructions, model \
             and mode: {}.",
            targets.named.join(", ")
        )
    };
    let installed: Vec<String> = targets
        .installed
        .iter()
        .map(|(id, name)| format!("{name} ({id})"))
        .collect();
    let engine_description = if installed.is_empty() {
        "An installed agent to run the task, by id or name. Leave out agent and \
         engine to run it on your own agent."
            .to_owned()
    } else {
        format!(
            "An installed agent to run the task, by id or name: {}. Leave out \
             agent and engine to run it on your own agent.",
            installed.join(", ")
        )
    };
    let child = json!({
        "type": "string",
        "description": "The delegated agent: its conversation id from list_children, or its task title or agent name when only one has it."
    });
    let mut tools = vec![
        Tool::new(
            DELEGATE,
            format!(
                "Hand a task to another Ottam agent: a named agent, any installed \
                 agent, or your own. It starts a new conversation with that agent and \
                 returns at once; keep working or end your turn. \
                 When the agent finishes, its report arrives in this conversation as a \
                 new message. Write everything the agent needs into the prompt. To follow \
                 up with an agent you already delegated to, use message_child rather than \
                 a new call. {NOT_PEERS}"
            ),
            schema(json!({
                "type": "object",
                "properties": {
                    "agent": {"type": "string", "description": agent_description},
                    "engine": {"type": "string", "description": engine_description},
                    "model": {"type": "string", "description": "A model the engine offers, by id or name. By default the engine's own, or yours when it runs on your agent."},
                    "mode": {"type": "string", "description": "A mode the engine offers, by id or name. By default its read-only mode; Oh-My-Pi's is a planning workflow, so it starts in `default` (asks before shell commands, not edits) unless you ask before acting. If you ask before acting, only a mode that asks too."},
                    "title": {"type": "string", "description": "A short name for the task, under 60 characters, shown to the user."},
                    "prompt": {"type": "string", "description": "The task, with the context it needs."},
                    "worktree": {"type": "boolean", "description": "Run the agent in a new Ottam worktree: its own branch and folder, cut from your checkout's last commit, so your uncommitted changes do not come along. Use it only when the user asks for a worktree, or when the agent would edit the same files as other running work; otherwise leave it out and the agent shares your folder. Its report names the branch and folder to merge from; once merged, remove_child_worktree cleans up."}
                },
                "required": ["prompt"]
            })),
        ),
        Tool::new(
            MESSAGE_CHILD,
            format!(
                "Send a follow-up to an agent you delegated to, in its own conversation. \
                 An idle agent reads it at once; a working one reads it when its turn \
                 ends. Its reply arrives here as a new message, so do not wait or poll. \
                 Use this, not SendMessage: {NOT_PEERS}"
            ),
            schema(json!({
                "type": "object",
                "properties": {
                    "child": child,
                    "message": {"type": "string", "description": "What to tell or ask the agent."}
                },
                "required": ["child", "message"]
            })),
        ),
        Tool::new(
            LIST_CHILDREN,
            format!(
                "List the agents this conversation delegated to, with each one's state \
                 (working, waiting on a permission, idle, failed, stopped) and the start \
                 of its latest report. {NOT_PEERS}"
            ),
            schema(json!({"type": "object", "properties": {}})),
        ),
        Tool::new(
            STOP_CHILD,
            "Stop a delegated agent's running turn. Its conversation keeps what it did; \
             message_child starts it again.",
            schema(json!({
                "type": "object",
                "properties": {"child": child},
                "required": ["child"]
            })),
        ),
        Tool::new(
            REMOVE_CHILD_WORKTREE,
            "Remove the worktree a delegated agent worked in, once its branch is merged \
             into your checkout. Refused, removing nothing, while the agent works, when \
             the worktree has uncommitted changes or commits your checkout does not \
             contain, or when another conversation uses it: those are the user's to \
             delete. The agent's conversation stays readable but cannot work again.",
            schema(json!({
                "type": "object",
                "properties": {"child": child},
                "required": ["child"]
            })),
        ),
    ];
    tools.extend(history_tools(false));
    tools
}

/// The tools a delegated child is offered.
fn child_tools() -> Vec<Tool> {
    let mut tools = vec![message_parent_tool()];
    tools.extend(history_tools(true));
    tools
}

fn message_parent_tool() -> Tool {
    Tool::new(
        MESSAGE_PARENT,
        "Send a message to the agent that delegated this task to you, while you keep \
         working: when you are blocked, or with a finding it needs now. It wakes an idle \
         parent at once. You need not report the end of your task this way: your final \
         message reaches the parent when you finish.",
        schema(json!({
            "type": "object",
            "properties": {
                "message": {"type": "string", "description": "What the parent needs to know."}
            },
            "required": ["message"]
        })),
    )
}

fn text_result(result: Result<String, String>) -> CallToolResponse {
    match result {
        Ok(text) => CallToolResult::success(vec![ContentBlock::text(text)]).into(),
        Err(text) => CallToolResult::error(vec![ContentBlock::text(text)]).into(),
    }
}

fn string_argument(request: &CallToolRequestParams, name: &str) -> Result<String, String> {
    request
        .arguments
        .as_ref()
        .and_then(|arguments| arguments.get(name))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| format!("`{name}` is required"))
}

/// A `delegate` call's arguments. A named agent brings its own model and
/// mode, so it takes neither, nor an engine.
fn delegate_command(request: &CallToolRequestParams) -> Result<Delegate, String> {
    let optional = |name| string_argument(request, name).ok();
    let prompt = string_argument(request, "prompt")?;
    let (engine, model, mode) = (optional("engine"), optional("model"), optional("mode"));
    let target = match optional("agent") {
        Some(_) if engine.is_some() || model.is_some() || mode.is_some() => {
            return Err(
                "A named agent has its own engine, model and mode: pass `agent` alone, or \
                 `engine` with an optional `model` and `mode`."
                    .to_owned(),
            )
        }
        Some(agent) => DelegateTarget::Named(agent),
        None => DelegateTarget::Agent {
            engine,
            model,
            mode,
        },
    };
    Ok(Delegate {
        target,
        title: optional("title"),
        prompt,
        worktree: bool_argument(request, "worktree")?,
    })
}

fn refused(refusal: Refusal) -> String {
    refusal.message
}

fn delegated_text(child: ChildName, worktree: bool) -> String {
    let place = if worktree {
        " It works in its own worktree; its report names the branch and folder."
    } else {
        ""
    };
    format!(
        "Delegated to {} in conversation {}. It is working now.{place} Its report \
         will arrive in this conversation as a new message when it finishes, so do \
         not wait or poll for it: continue with other work, or end your turn.",
        child.name, child.conversation_id.0
    )
}

fn worktree_removed_text(removed: RemovedWorktree) -> String {
    let RemovedWorktree {
        child,
        path,
        branch,
        branch_kept,
        note,
    } = removed;
    let branch = if branch_kept {
        format!("Its branch {branch} is kept.")
    } else {
        format!("Its branch {branch} had no commits of its own and was deleted.")
    };
    let note = note.map(|note| format!(" {note}")).unwrap_or_default();
    format!(
        "Removed {} ({})'s worktree at {path}. {branch}{note} Its conversation stays \
         readable with get_session_messages, but it cannot work again.",
        child.name, child.conversation_id.0
    )
}

fn children_text(children: Vec<ChildListing>) -> String {
    if children.is_empty() {
        return "This conversation has not delegated to any agent.".to_owned();
    }
    let lines: Vec<String> = children
        .into_iter()
        .map(|listing| {
            let mut line = format!(
                "- {} ({}): {}",
                listing.child.name,
                listing.child.conversation_id.0,
                listing.state.label()
            );
            if let Some(worktree) = listing.worktree {
                line.push_str(&format!(". {worktree}"));
            }
            if let Some(report) = listing.report_excerpt {
                // A stopped or failed turn's last words are not a report.
                let label = match listing.state {
                    ChildState::Idle => "Latest report",
                    _ => "Its last message before that",
                };
                line.push_str(&format!(". {label}: \"{report}\""));
            }
            line
        })
        .collect();
    lines.join("\n")
}

fn child_message_text((child, delivery): (ChildName, Delivery)) -> String {
    match delivery {
        Delivery::Now => format!(
            "{} ({}) is reading your message now. Its reply arrives in this \
             conversation as a new message when it finishes, so do not wait or poll \
             for it.",
            child.name, child.conversation_id.0
        ),
        Delivery::AtTurnEnd | Delivery::HeldForUser => format!(
            "{} ({}) is working, so your message waits for the end of its turn. It \
             reads it then, and its reply arrives here as a new message.",
            child.name, child.conversation_id.0
        ),
    }
}

fn child_stop_text((child, stop): (ChildName, ChildStop)) -> String {
    match stop {
        ChildStop::Stopped => format!(
            "Stopped {} ({}). Its conversation keeps what it did so far; message_child \
             starts it again.",
            child.name, child.conversation_id.0
        ),
        ChildStop::NotWorking(state) => format!(
            "{} ({}) is not working; it is {}.",
            child.name,
            child.conversation_id.0,
            state.label()
        ),
    }
}

fn parent_message_text(delivery: Delivery) -> String {
    match delivery {
        Delivery::Now => "Your parent is reading your message now. Keep working on your task; \
                          its reply, if any, arrives as a new message after your turn."
            .to_owned(),
        Delivery::AtTurnEnd => "Your parent is busy, so your message waits for the end of its \
                                turn. Keep working on your task."
            .to_owned(),
        Delivery::HeldForUser => "Your parent has been woken often enough without the user, \
                                  so your message waits for the user's next message. Keep \
                                  working on your task."
            .to_owned(),
    }
}

/// A flag, absent as false, which some agents send as a string.
fn bool_argument(request: &CallToolRequestParams, name: &str) -> Result<bool, String> {
    let Some(value) = request
        .arguments
        .as_ref()
        .and_then(|arguments| arguments.get(name))
        .filter(|value| !value.is_null())
    else {
        return Ok(false);
    };
    value
        .as_bool()
        .or_else(|| match value.as_str().map(str::trim) {
            Some(text) if text.eq_ignore_ascii_case("true") => Some(true),
            Some(text) if text.eq_ignore_ascii_case("false") => Some(false),
            _ => None,
        })
        .ok_or_else(|| format!("`{name}` must be true or false"))
}

/// A whole number argument, which some agents send as a string.
fn number_argument(request: &CallToolRequestParams, name: &str) -> Result<Option<u64>, String> {
    let Some(value) = request
        .arguments
        .as_ref()
        .and_then(|arguments| arguments.get(name))
        .filter(|value| !value.is_null())
    else {
        return Ok(None);
    };
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
        .map(Some)
        .ok_or_else(|| format!("`{name}` must be a whole number"))
}

impl McpEndpoint for OttamEndpoint {
    fn info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }

    fn list_tools(
        &self,
        caller: McpCaller,
        _request: Option<PaginatedRequestParams>,
    ) -> BoxFuture<'_, Result<ListToolsResult, ErrorData>> {
        Box::pin(async move {
            // A shared token's listing names no session, and its caller is
            // whichever conversation minted the token. Its sessions may be
            // parents or children, so it lists both sets and a call outside
            // the caller's role is refused when it calls.
            let tools = if caller.shared {
                let mut tools = parent_tools(&self.tools.delegation_targets().await);
                tools.push(message_parent_tool());
                tools
            } else if self.tools.role(&agent_caller(&caller)).await == Role::Child {
                child_tools()
            } else {
                parent_tools(&self.tools.delegation_targets().await)
            };
            Ok(ListToolsResult::with_all_items(tools))
        })
    }

    fn call_tool(
        &self,
        caller: McpCaller,
        mut request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> BoxFuture<'_, Result<CallToolResponse, ErrorData>> {
        Box::pin(async move {
            let meta = request.meta.take();
            let meta = meta
                .as_ref()
                .map(|meta| &meta.0 .0)
                .or(Some(&context.meta.0 .0));
            // Ottam's tools act as a conversation, so a call that names a
            // session other than the token's speaks for none of them, even
            // when attribution would fall back to the only bound one.
            let unbound = caller.names_unbound_session(meta);
            let caller = caller.attributed(meta);
            if unbound || (caller.shared && caller.session_id.is_none()) {
                return Ok(text_result(Err(
                    "Ottam could not tell which conversation made this call".to_owned(),
                )));
            }
            let name = request.name.to_string();
            let caller = agent_caller(&caller);
            let conversation = || string_argument(&request, "conversation").ok();
            let result = match name.as_str() {
                DELEGATE => match delegate_command(&request) {
                    Ok(command) => {
                        let worktree = command.worktree;
                        self.tools
                            .delegate(caller, command)
                            .await
                            .map(|child| delegated_text(child, worktree))
                            .map_err(refused)
                    }
                    Err(error) => Err(self.argument_error(&caller, &name, error).await),
                },
                LIST_CHILDREN => self
                    .tools
                    .list_children(caller)
                    .await
                    .map(children_text)
                    .map_err(refused),
                GET_CONVERSATION_INFO => {
                    self.tools.conversation_info(caller).await.map_err(refused)
                }
                MESSAGE_CHILD => match (
                    string_argument(&request, "child"),
                    string_argument(&request, "message"),
                ) {
                    (Ok(child), Ok(message)) => self
                        .tools
                        .message_child(caller, child, message)
                        .await
                        .map(child_message_text)
                        .map_err(refused),
                    (Err(error), _) | (_, Err(error)) => {
                        Err(self.argument_error(&caller, &name, error).await)
                    }
                },
                STOP_CHILD => match string_argument(&request, "child") {
                    Ok(child) => self
                        .tools
                        .stop_child(caller, child)
                        .await
                        .map(child_stop_text)
                        .map_err(refused),
                    Err(error) => Err(self.argument_error(&caller, &name, error).await),
                },
                REMOVE_CHILD_WORKTREE => match string_argument(&request, "child") {
                    Ok(child) => self
                        .tools
                        .remove_child_worktree(caller, child)
                        .await
                        .map(worktree_removed_text)
                        .map_err(refused),
                    Err(error) => Err(self.argument_error(&caller, &name, error).await),
                },
                MESSAGE_PARENT => match string_argument(&request, "message") {
                    Ok(message) => self
                        .tools
                        .message_parent(caller, message)
                        .await
                        .map(parent_message_text)
                        .map_err(refused),
                    Err(error) => Err(self.argument_error(&caller, &name, error).await),
                },
                GET_SESSION_MESSAGES => match (
                    number_argument(&request, "before"),
                    number_argument(&request, "limit"),
                ) {
                    (Ok(before), Ok(limit)) => self
                        .tools
                        .read_history(
                            caller,
                            ReadHistory {
                                conversation: conversation(),
                                before,
                                limit,
                            },
                        )
                        .await
                        .map_err(refused),
                    (Err(error), _) | (_, Err(error)) => Err(error),
                },
                GET_SESSION_TOOLCALL_OUTPUT => match (
                    string_argument(&request, "tool_call_id"),
                    number_argument(&request, "offset"),
                ) {
                    (Ok(tool_call_id), Ok(offset)) => self
                        .tools
                        .read_tool_call(
                            caller,
                            ReadToolCall {
                                conversation: conversation(),
                                tool_call_id,
                                offset,
                            },
                        )
                        .await
                        .map_err(refused),
                    (Err(error), _) | (_, Err(error)) => Err(error),
                },
                other => {
                    return Err(ErrorData::invalid_params(
                        format!("unknown tool {other}"),
                        None,
                    ))
                }
            };
            Ok(text_result(result))
        })
    }
}
