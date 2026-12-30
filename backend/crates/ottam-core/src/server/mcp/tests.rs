//! What clients see when an `mcp.*` request fails: the whole error object,
//! so a kind, message, or flag that changes on the way out fails here.
//!
//! Every other MCP unit test is in the `ottam-mcp` crate, which a filter on
//! Core's tests never runs: use `cargo test -p ottam-mcp`.

use super::handle_mcp_request;
use ottam_mcp::test_support::MemorySecretStore;
use ottam_mcp::{McpServers, McpService};
use ottam_protocol::{ProtocolRequest, RequestID};
use ottam_storage::repositories::{McpServerRecord, McpServerRepository};
use ottam_storage::Database;
use serde_json::{json, Value};
use std::sync::Arc;
use tempfile::TempDir;

struct Requests {
    _home: TempDir,
    database: Database,
    service: McpService,
}

impl Requests {
    fn new(redirect_port: u16) -> Self {
        let home = TempDir::new().expect("home");
        let database = Database::open_test_home(home.path().to_owned()).expect("database");
        let servers = McpServers::new(database.clone(), Arc::new(MemorySecretStore::default()));
        Self {
            _home: home,
            database,
            service: McpService::new(servers, Arc::new(|_| {}), redirect_port),
        }
    }

    async fn send(&self, method: &str, params: Value) -> Value {
        let request = ProtocolRequest::new(RequestID::Number(1), method, params);
        handle_mcp_request(&self.service, request).await
    }

    /// Adds a server and gives its id.
    async fn add(&self, name: &str, transport: Value) -> Value {
        let config = json!({"name": name, "transport": transport});
        let added = self.send("mcp.add", json!({"config": config})).await;
        added["result"]["server"]["serverID"].clone()
    }

    #[track_caller]
    fn refused(response: Value, kind: &str, recoverable: bool, message: &str) {
        assert_eq!(
            response["error"],
            json!({
                "code": -32000,
                "message": message,
                "data": {"kind": kind, "recoverable": recoverable},
            })
        );
    }
}

fn local(command: &str, env: Value) -> Value {
    json!({"kind": "stdio", "command": command, "args": [], "env": env})
}

fn remote(url: &str, headers: Value) -> Value {
    json!({"kind": "http", "url": url, "headers": headers})
}

#[tokio::test]
async fn a_refused_config_keeps_its_wire_error() {
    let requests = Requests::new(0);
    let url = "http://127.0.0.1:9/mcp";
    let name = "A server name is 1 to 64 letters, digits, hyphens, or underscores";
    let cases = [
        ("", local("server", json!([])), "invalidMcpServer", name),
        ("a b", local("server", json!([])), "invalidMcpServer", name),
        (
            "Computer",
            local("server", json!([])),
            "mcpServerNameReserved",
            "The name computer is Ottam's own; choose another",
        ),
        (
            "one",
            local("  ", json!([])),
            "invalidMcpServer",
            "A local server needs a command",
        ),
        (
            "one",
            local("server", json!([{"name": "A=B", "value": "x"}])),
            "invalidMcpServer",
            "\"A=B\" is not a valid environment variable name",
        ),
        (
            "one",
            remote("nowhere", json!([])),
            "invalidMcpServer",
            "A remote server needs a valid URL",
        ),
        (
            "one",
            remote("file:///etc/passwd", json!([])),
            "invalidMcpServer",
            "A remote server's URL starts with http or https",
        ),
        (
            "one",
            remote(url, json!([{"name": "Bad Header", "value": "x"}])),
            "invalidMcpServer",
            "\"Bad Header\" is not a valid header name",
        ),
        (
            "one",
            remote(
                url,
                json!([{"name": "X-Key", "value": "a"}, {"name": "x-key", "value": "b"}]),
            ),
            "invalidMcpServer",
            "x-key is set twice",
        ),
        (
            "one",
            remote(url, json!([{"name": "X-Key"}])),
            "invalidMcpServer",
            "X-Key needs a value",
        ),
        (
            "one",
            remote(url, json!([{"name": "X-Key", "secret": true}])),
            "invalidMcpServer",
            "X-Key needs a value",
        ),
    ];
    for (name, transport, kind, message) in cases {
        let config = json!({"name": name, "transport": transport});
        let response = requests.send("mcp.add", json!({"config": config})).await;
        Requests::refused(response, kind, true, message);
    }
}

#[tokio::test]
async fn a_refused_change_keeps_its_wire_error() {
    let requests = Requests::new(0);
    let server = requests.add("one", local("server", json!([]))).await;
    requests.add("two", local("server", json!([]))).await;
    let config = json!({"name": "two", "transport": local("server", json!([]))});

    // Storage's own failure, passed through.
    let taken = requests
        .send(
            "mcp.update",
            json!({"serverID": server, "config": config.clone()}),
        )
        .await;
    Requests::refused(
        taken,
        "mcpServerNameTaken",
        true,
        "another MCP server already has this name",
    );

    let missing = "No MCP server has this id";
    for (method, params) in [
        (
            "mcp.update",
            json!({"serverID": "missing", "config": config}),
        ),
        ("mcp.remove", json!({"serverID": "missing"})),
        ("mcp.signIn", json!({"serverID": "missing"})),
        ("mcp.signOut", json!({"serverID": "missing"})),
        (
            "mcp.setWorkspaceEnabled",
            json!({"serverID": "missing", "workspaceID": "missing", "enabled": false}),
        ),
    ] {
        let response = requests.send(method, params).await;
        Requests::refused(response, "mcpServerNotFound", false, missing);
    }

    let workspace = requests
        .send(
            "mcp.setWorkspaceEnabled",
            json!({"serverID": server, "workspaceID": "missing", "enabled": false}),
        )
        .await;
    Requests::refused(
        workspace,
        "workspaceNotFound",
        false,
        "No workspace has this id",
    );

    for method in ["mcp.signIn", "mcp.signOut"] {
        let response = requests.send(method, json!({"serverID": server})).await;
        Requests::refused(
            response,
            "mcpServerNotRemote",
            false,
            "Only remote servers sign in; a local server's credentials go in its environment",
        );
    }
}

#[tokio::test]
async fn an_unreadable_stored_server_keeps_its_wire_error() {
    let requests = Requests::new(0);
    let record = McpServerRecord {
        id: "broken".into(),
        name: "broken".into(),
        transport_json: "{}".into(),
        created_at: 0,
        updated_at: 0,
    };
    requests
        .database
        .run("test.mcp.broken", move |connection| {
            McpServerRepository::insert(connection, &record)
        })
        .await
        .expect("stores");
    let response = requests.send("mcp.list", json!({})).await;
    Requests::refused(
        response,
        "invalidStoredMcpServer",
        false,
        "a stored MCP server is unreadable",
    );
}

#[tokio::test]
async fn a_sign_in_that_cannot_listen_keeps_its_wire_error() {
    let held = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("holds a port");
    let port = held.local_addr().expect("an address").port();
    let requests = Requests::new(port);
    let server = requests
        .add("remote", remote("http://127.0.0.1:9/mcp", json!([])))
        .await;
    let response = requests
        .send("mcp.signIn", json!({"serverID": server}))
        .await;
    Requests::refused(
        response,
        "mcpRedirectPortInUse",
        true,
        &format!("Another app is using port {port}, where sign-ins return. Quit it and try again."),
    );
}

#[tokio::test]
async fn a_failed_import_keeps_its_wire_error() {
    let requests = Requests::new(0);
    let import = |source: Value| requests.send("mcp.importCandidates", json!({"source": source}));
    Requests::refused(
        import(json!({"kind": "setup", "harnessID": "opencode"})).await,
        "invalidParams",
        false,
        "Import reads Claude Code and Codex setups",
    );
    let folder = TempDir::new().expect("a folder");
    let path = folder.path().display().to_string();
    Requests::refused(
        import(json!({"kind": "file", "path": path})).await,
        "mcpImportUnreadable",
        true,
        &format!("There is no .mcp.json at {path}"),
    );
    let file = folder.path().join(".mcp.json");
    std::fs::write(&file, "{").expect("writes");
    Requests::refused(
        import(json!({"kind": "file", "path": path})).await,
        "mcpImportUnreadable",
        true,
        &format!("{} is not valid JSON", file.display()),
    );
}
