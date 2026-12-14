//! Local Codex app-server client. Authentication stays in Codex; GeoverseGIS
//! never reads OAuth tokens. GIS and source-code work have separate threads.
use super::tools::{ToolCall, ToolResult, AI_TOOLS};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::mpsc,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Gis,
    Code,
}
impl Mode {
    pub fn index(self) -> usize {
        if self == Self::Gis {
            0
        } else {
            1
        }
    }
    pub fn label(self) -> &'static str {
        if self == Self::Gis {
            "GIS Tools"
        } else {
            "Code Changes"
        }
    }
}
#[derive(Default)]
pub struct Conversation {
    pub messages: Vec<(String, String)>,
    pub draft: String,
    thread: Option<String>,
    context: String,
}
#[derive(Clone)]
pub struct Approval {
    pub id: Value,
    pub mode: Mode,
    pub title: String,
    pub detail: String,
    pub call: Option<ToolCall>,
}
struct Transport {
    child: Option<Child>,
    tx: mpsc::Sender<Value>,
    rx: mpsc::Receiver<Value>,
}
impl Drop for Transport {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
#[derive(Clone)]
enum Pending {
    Initialize,
    Account,
    Login,
    Thread(Mode, String),
    Turn,
    Other,
}

pub struct Client {
    transport: Option<Transport>,
    next: u64,
    pending: HashMap<u64, Pending>,
    pub ready: bool,
    pub connected: bool,
    pub account: String,
    pub login_pending: bool,
    want_login: bool,
    pub browser_url: Option<String>,
    pub login_url: Option<String>,
    login_id: Option<String>,
    pub error: Option<String>,
    pub conversations: [Conversation; 2],
    pub approvals: Vec<Approval>,
    tool_requests: HashMap<String, Value>,
    items: HashMap<String, Value>,
    pub active: Option<Mode>,
    turn: Option<String>,
    stop_requested: bool,
    pub model: String,
    pub workspace: PathBuf,
}
impl Default for Client {
    fn default() -> Self {
        Self {
            transport: None,
            next: 1,
            pending: HashMap::new(),
            ready: false,
            connected: false,
            account: String::new(),
            login_pending: false,
            want_login: false,
            browser_url: None,
            login_url: None,
            login_id: None,
            error: None,
            conversations: Default::default(),
            approvals: vec![],
            tool_requests: HashMap::new(),
            items: HashMap::new(),
            active: None,
            turn: None,
            stop_requested: false,
            model: String::new(),
            workspace: PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        }
    }
}
impl Client {
    pub fn is_busy(&self) -> bool {
        self.active.is_some()
    }
    pub fn has_tool(&self, id: &str) -> bool {
        self.tool_requests.contains_key(id)
    }
    fn write(&mut self, value: Value) {
        if !self
            .transport
            .as_ref()
            .is_some_and(|t| t.tx.send(value).is_ok())
        {
            self.fail("Codex connection is closed. Connect again.");
        }
    }
    fn request(&mut self, method: &str, params: Value, pending: Pending) {
        let id = self.next;
        self.next += 1;
        self.pending.insert(id, pending);
        self.write(json!({"id":id,"method":method,"params":params}));
    }
    fn fail(&mut self, message: &str) {
        self.error = Some(message.to_string());
        self.active = None;
        self.turn = None;
        self.login_pending = false;
    }
    pub fn connect(&mut self, repaint: eframe::egui::Context) {
        self.error = None;
        self.login_url = None;
        self.browser_url = None;
        self.login_pending = true;
        self.want_login = true;
        if self.transport.is_some() {
            self.request(
                "account/read",
                json!({"refreshToken":false}),
                Pending::Account,
            );
            return;
        }
        let spawned = Command::new("codex")
            .args([
                "-c",
                "mcp_servers={}",
                "-c",
                "features.apps=false",
                "-c",
                "web_search=\"disabled\"",
                "app-server",
                "--listen",
                "stdio://",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let mut child = match spawned {
            Ok(c) => c,
            Err(e) => {
                self.fail(&format!("Install the Codex CLI to use ChatGPT account sign-in ({e}). API-key connections remain available."));
                return;
            }
        };
        let mut stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, send) = mpsc::channel::<Value>();
        let (receive, rx) = mpsc::channel();
        let errors = receive.clone();
        let error_repaint = repaint.clone();
        std::thread::spawn(move || {
            for value in send {
                if serde_json::to_writer(&mut stdin, &value)
                    .and_then(|_| stdin.write_all(b"\n").map_err(serde_json::Error::io))
                    .is_err()
                {
                    let _ = errors.send(json!({"transport_error":"Codex input closed"}));
                    error_repaint.request_repaint();
                    break;
                }
            }
        });
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                match line {
                    Ok(line) => {
                        if let Ok(value) = serde_json::from_str::<Value>(&line) {
                            if receive.send(value).is_err() {
                                return;
                            }
                            repaint.request_repaint();
                        }
                    }
                    Err(_) => break,
                }
            }
            let _=receive.send(json!({"transport_error":"Codex app-server stopped. Check your Codex installation and reconnect."}));
            repaint.request_repaint();
        });
        self.transport = Some(Transport {
            child: Some(child),
            tx,
            rx,
        });
        self.ready = false;
        self.request("initialize",json!({"clientInfo":{"name":"geoversegis","title":"GeoverseGIS","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}}),Pending::Initialize);
    }
    pub fn disconnect(&mut self) {
        self.transport = None;
        self.login_url = None;
        self.browser_url = None;
        self.login_id = None;
        self.pending.clear();
        self.tool_requests.clear();
        self.approvals.clear();
        self.ready = false;
        self.connected = false;
        self.login_pending = false;
        self.active = None;
        self.turn = None;
        for c in &mut self.conversations {
            c.thread = None;
        }
    }
    pub fn cancel_login(&mut self) {
        if let Some(id) = self.login_id.take() {
            self.request(
                "account/login/cancel",
                json!({"loginId":id}),
                Pending::Other,
            );
        } else {
            self.disconnect();
        }
        self.login_pending = false;
        self.login_url = None;
        self.browser_url = None;
        self.want_login = false;
    }

    pub fn reset(&mut self, mode: Mode) {
        if !self.is_busy() {
            self.conversations[mode.index()] = Conversation::default();
        }
    }
    pub fn ask(&mut self, mode: Mode, text: String, system: String) {
        if self.is_busy() || text.trim().is_empty() {
            return;
        }
        if !self.connected {
            self.fail("Choose Continue with ChatGPT before sending a message.");
            return;
        }
        let cwd = if mode == Mode::Code {
            self.workspace.clone()
        } else {
            std::env::temp_dir()
        };
        if !cwd.is_dir() {
            self.fail("Choose an existing source folder for Code Changes.");
            return;
        }
        let identity = format!("{}|{}", cwd.display(), self.model);
        let c = &mut self.conversations[mode.index()];
        if c.context != identity {
            c.thread = None;
            c.context = identity;
        }
        c.messages.push(("You".into(), text.clone()));
        self.error = None;
        self.active = Some(mode);
        self.stop_requested = false;
        if let Some(thread) = c.thread.clone() {
            self.start_turn(&thread, text, mode, system);
            return;
        }
        let instructions = if mode == Mode::Gis {
            format!("{system}\nGIS Tools mode: use only the supplied GIS functions. Never run shell commands or edit source code. Ask the user to switch to Code Changes for programming. Results default to /tmp and load into Layers.")
        } else {
            "Code Changes mode in the user's selected GeoverseGIS source folder. Implement requested source changes and run relevant checks. Preserve existing changes. Show proposed changes and validation. A Rust change needs a rebuild/restart; do not claim the running app was hot-updated. GIS layer/tool-parameter changes belong in GIS Tools mode. Do not access credentials or change files outside the selected source folder. Do not launch subagents.".into()
        };
        let mut params = json!({"cwd":cwd,"ephemeral":true,"sandbox":"read-only","approvalPolicy":if mode==Mode::Code {"untrusted"} else {"never"},"approvalsReviewer":"user","developerInstructions":instructions,"config":{"features.shell_tool":mode==Mode::Code,"features.apps":false,"features.browser_use":false,"features.computer_use":false,"web_search":"disabled","mcp_servers":{}}});
        if !self.model.trim().is_empty() {
            params["model"] = json!(self.model.trim());
        }
        if mode == Mode::Gis {
            params["dynamicTools"] = gis_specs();
            params["environments"] = json!([]);
        }
        self.request(
            "thread/start",
            params,
            Pending::Thread(mode, format!("{system}\n\nUser request: {text}")),
        );
    }
    fn start_turn(&mut self, thread: &str, text: String, mode: Mode, system: String) {
        let input = if mode == Mode::Gis && !system.is_empty() {
            format!("Current project context:\n{system}\n\nUser request: {text}")
        } else {
            text
        };
        self.request(
            "turn/start",
            json!({"threadId":thread,"input":[{"type":"text","text":input}]}),
            Pending::Turn,
        );
    }
    pub fn interrupt(&mut self) {
        self.stop_requested = true;
        if let (Some(mode), Some(turn)) = (self.active, self.turn.clone()) {
            if let Some(thread) = self.conversations[mode.index()].thread.clone() {
                self.stop_requested = false;
                self.request(
                    "turn/interrupt",
                    json!({"threadId":thread,"turnId":turn}),
                    Pending::Other,
                );
            }
        }
    }
    pub fn complete_tool(&mut self, result: &ToolResult) {
        if let Some(id) = self.tool_requests.remove(&result.id) {
            self.write(json!({"id":id,"result":{"contentItems":[{"type":"inputText","text":result.content}],"success":!result.is_error}}));
            self.conversations[0]
                .messages
                .push(("Tool".into(), result.content.chars().take(6000).collect()));
        }
    }
    pub fn decide(&mut self, index: usize, approved: bool) -> Option<ToolCall> {
        if index >= self.approvals.len() {
            return None;
        }
        let approval = self.approvals.remove(index);
        if let Some(call) = approval.call {
            if approved {
                return Some(call);
            }
            self.complete_tool(&ToolResult::error(
                &call,
                "User declined. Do not retry this operation.",
            ));
        } else {
            self.write(json!({"id":approval.id,"result":{"decision":if approved {"accept"}else{"decline"}}}));
        }
        None
    }
    pub fn poll(&mut self) -> Vec<ToolCall> {
        let mut messages = vec![];
        if let Some(t) = &self.transport {
            while let Ok(message) = t.rx.try_recv() {
                messages.push(message);
            }
        }
        let mut calls = vec![];
        for msg in messages {
            calls.extend(self.receive(msg));
        }
        calls
    }
    fn mode_for(&self, params: &Value) -> Option<Mode> {
        let thread = params.get("threadId").and_then(Value::as_str)?;
        [Mode::Gis, Mode::Code]
            .into_iter()
            .find(|m| self.conversations[m.index()].thread.as_deref() == Some(thread))
    }
    fn receive(&mut self, msg: Value) -> Vec<ToolCall> {
        let mut calls = vec![];
        if let Some(error) = msg["transport_error"].as_str() {
            self.fail(error);
            self.transport = None;
            self.ready = false;
            self.connected = false;
            self.pending.clear();
            self.tool_requests.clear();
            self.approvals.clear();
            return calls;
        }
        if let Some(id) = msg["id"].as_u64().filter(|_| msg.get("method").is_none()) {
            let Some(pending) = self.pending.remove(&id) else {
                return calls;
            };
            if let Some(error) = msg.get("error") {
                self.fail(error["message"].as_str().unwrap_or("Codex request failed"));
                return calls;
            }
            let result = &msg["result"];
            match pending {
                Pending::Initialize => {
                    self.ready = true;
                    self.write(json!({"method":"initialized","params":{}}));
                    self.request(
                        "account/read",
                        json!({"refreshToken":false}),
                        Pending::Account,
                    );
                }
                Pending::Account => {
                    self.connected = result["account"]["type"] == "chatgpt";
                    if self.connected {
                        self.login_pending = false;
                    }
                    self.account = result["account"]["email"]
                        .as_str()
                        .unwrap_or("ChatGPT account")
                        .into();
                    if self.want_login && !self.connected {
                        self.want_login = false;
                        self.login_pending = true;
                        self.request(
                            "account/login/start",
                            json!({"type":"chatgpt"}),
                            Pending::Login,
                        );
                    } else {
                        self.want_login = false;
                    }
                }
                Pending::Login => {
                    self.login_id = result["loginId"].as_str().map(str::to_string);
                    if let Some(url) = result["authUrl"].as_str() {
                        if valid_auth_url(url) {
                            self.browser_url = Some(url.into());
                            self.login_url = Some(url.into());
                        } else {
                            self.fail("Codex returned an unexpected sign-in URL.");
                        }
                    }
                }
                Pending::Thread(mode, text) => {
                    if let Some(thread) = result["thread"]["id"].as_str() {
                        let thread = thread.to_string();
                        self.conversations[mode.index()].thread = Some(thread.clone());
                        self.start_turn(&thread, text, mode, String::new());
                    } else {
                        self.fail("Codex returned no conversation ID.");
                    }
                }
                Pending::Turn => {
                    self.turn = result["turn"]["id"].as_str().map(str::to_string);
                    if self.stop_requested {
                        self.interrupt();
                    }
                }
                Pending::Other => {}
            }
            return calls;
        }
        let method = msg["method"].as_str().unwrap_or("");
        let params = &msg["params"];
        if method == "account/login/completed" {
            self.login_pending = false;
            self.login_url = None;
            self.login_id = None;
            if params["success"] == true {
                self.request(
                    "account/read",
                    json!({"refreshToken":false}),
                    Pending::Account,
                );
            } else {
                self.fail(params["error"].as_str().unwrap_or("Sign-in was cancelled."));
            }
            return calls;
        }
        if method == "account/updated" {
            if params["authMode"].is_null() {
                self.connected = false;
            } else {
                self.request(
                    "account/read",
                    json!({"refreshToken":false}),
                    Pending::Account,
                );
            }
            return calls;
        }
        let mode = self.mode_for(params);
        if msg.get("id").is_some() {
            let id = msg["id"].clone();
            match (method, mode) {
                ("item/tool/call", Some(Mode::Gis)) => {
                    let name = params["tool"].as_str().unwrap_or("");
                    let call = ToolCall {
                        id: format!("codex:{}", params["callId"].as_str().unwrap_or("unknown")),
                        name: name.into(), arguments: params["arguments"].clone(),
                    };
                    self.tool_requests.insert(call.id.clone(), id.clone());
                    if name == "run_console" || super::tools::find(name).is_none() {
                        self.complete_tool(&ToolResult::error(&call, "This operation is not available in GIS Tools mode."));
                    } else if call.needs_approval() {
                        self.approvals.push(Approval {id, mode: Mode::Gis, title: call.summary(), detail: call.detail(), call: Some(call)});
                    } else { calls.push(call); }
                }
                ("item/commandExecution/requestApproval" | "item/fileChange/requestApproval", Some(Mode::Code)) => {
                    let item = params["itemId"].as_str().and_then(|id| self.items.get(id));
                    if method.contains("fileChange") {
                        let changes_ok = item.and_then(|item| item["changes"].as_array()).is_some_and(|changes| {
                            !changes.is_empty() && changes.iter().all(|change| change["path"].as_str().is_some_and(|path| inside_workspace(std::path::Path::new(path), &self.workspace)))
                        });
                        let grant_ok = params["grantRoot"].as_str().is_none_or(|root| inside_workspace(std::path::Path::new(root), &self.workspace));
                        if !changes_ok || !grant_ok {
                            self.error = Some("Declined source changes outside the selected folder, or changes without a reviewable patch.".into());
                            self.write(json!({"id":id,"result":{"decision":"decline"}}));
                            return calls;
                        }
                    }
                    self.approvals.push(Approval {
                        id, mode: Mode::Code,
                        title: if method.contains("fileChange") {"Review source changes"} else {"Review command"}.into(),
                        detail: format!("{}\n{}", serde_json::to_string_pretty(params).unwrap_or_default(), item.map(|v| serde_json::to_string_pretty(v).unwrap_or_default()).unwrap_or_default()),
                        call: None,
                    });
                }
                ("item/commandExecution/requestApproval" | "item/fileChange/requestApproval", _) => self.write(json!({"id":id,"result":{"decision":"decline"}})),
                ("item/permissions/requestApproval", _) => self.write(json!({"id":id,"result":{"permissions":{},"scope":"turn"}})),
                _ => self.write(json!({"id":id,"error":{"code":-32601,"message":"This client does not support this request. Ask the user in an assistant message instead."}})),
            }

            return calls;
        }
        if method == "serverRequest/resolved" {
            self.approvals.retain(|a| a.id != params["requestId"]);
            return calls;
        }
        let Some(mode) = mode.or(self.active) else {
            return calls;
        };
        match method {
            "turn/started" => {
                self.active = Some(mode);
                self.turn = params["turn"]["id"].as_str().map(str::to_string);
                if self.stop_requested {
                    self.interrupt();
                }
            }
            "item/started" => {
                if let Some(id) = params["item"]["id"].as_str() {
                    self.items.insert(id.into(), params["item"].clone());
                }
            }
            "item/completed" => {
                let item = &params["item"];
                let kind = item["type"].as_str().unwrap_or("");
                if kind == "agentMessage" {
                    if let Some(text) = item["text"].as_str() {
                        self.conversations[mode.index()]
                            .messages
                            .push(("ChatGPT".into(), text.into()));
                    }
                } else if mode == Mode::Code && matches!(kind, "fileChange" | "commandExecution") {
                    let detail = if kind == "fileChange" {
                        serde_json::to_string_pretty(&item["changes"]).unwrap_or_default()
                    } else {
                        format!(
                            "{}\n{}",
                            item["command"].as_str().unwrap_or("Command"),
                            item["aggregatedOutput"].as_str().unwrap_or("")
                        )
                    };
                    self.conversations[1]
                        .messages
                        .push(("Code activity".into(), detail.chars().take(16000).collect()));
                }
            }
            "turn/completed" => {
                self.active = None;
                self.turn = None;
                self.approvals.retain(|a| a.mode != mode);
                self.tool_requests.clear();
                self.items.clear();
                if !params["turn"]["error"].is_null() {
                    self.error =
                        Some(serde_json::to_string(&params["turn"]["error"]).unwrap_or_default());
                }
            }
            "error" => {
                let message = params["error"]["message"]
                    .as_str()
                    .or_else(|| params["message"].as_str())
                    .unwrap_or("Codex reported an error.");
                self.error = Some(message.to_string());
                if params["willRetry"] != true {
                    self.active = None;
                    self.turn = None;
                }
            }
            _ => {}
        }
        calls
    }
}
fn inside_workspace(path: &std::path::Path, workspace: &std::path::Path) -> bool {
    use std::path::Component;
    if path
        .components()
        .any(|part| matches!(part, Component::ParentDir))
    {
        return false;
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        workspace.join(path)
    };
    let root = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf());
    if !absolute.starts_with(workspace) && !absolute.starts_with(&root) {
        return false;
    }
    let mut ancestor = absolute.as_path();
    while ancestor.symlink_metadata().is_err() {
        let Some(parent) = ancestor.parent() else {
            return false;
        };
        ancestor = parent;
    }
    ancestor
        .canonicalize()
        .is_ok_and(|path| path.starts_with(root))
}

fn gis_specs() -> Value {
    Value::Array(AI_TOOLS.iter().filter(|t| t.name!="run_console").map(|tool|json!({"type":"function","name":tool.name,"description":tool.description,"inputSchema":serde_json::from_str::<Value>(tool.schema).unwrap()})).collect())
}
fn valid_auth_url(url: &str) -> bool {
    url.starts_with("https://auth.openai.com/") || url.starts_with("https://chatgpt.com/")
}

#[cfg(test)]
mod tests {
    use super::*;
    fn client() -> (Client, mpsc::Receiver<Value>) {
        let (tx, outgoing) = mpsc::channel();
        let (_, rx) = mpsc::channel();
        let mut c = Client::default();
        c.connected = true;
        c.ready = true;
        c.transport = Some(Transport {
            child: None,
            tx,
            rx,
        });
        (c, outgoing)
    }
    fn reply(c: &mut Client, request: &Value, result: Value) {
        c.receive(json!({"id":request["id"],"result":result}));
    }
    #[test]
    fn code_file_approvals_cannot_silently_escape_the_selected_folder() {
        let (mut c, out) = client();
        c.conversations[1].thread = Some("code".into());
        c.receive(json!({"method":"item/started","params":{"threadId":"code","item":{"id":"outside","type":"fileChange","changes":[{"path":"/etc/geoversegis-test","diff":"bad"}]}}}));
        c.receive(json!({"id":"outside","method":"item/fileChange/requestApproval","params":{"threadId":"code","itemId":"outside"}}));
        assert!(c.approvals.is_empty());
        assert_eq!(out.recv().unwrap()["result"]["decision"], "decline");
        assert!(!inside_workspace(
            std::path::Path::new("../elsewhere"),
            &c.workspace
        ));
        #[cfg(unix)]
        {
            let dir = std::env::temp_dir()
                .join(format!("geoversegis-source-scope-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            std::os::unix::fs::symlink(
                dir.parent().unwrap().join("not-a-geoversegis-source-file"),
                dir.join("escape"),
            )
            .unwrap();
            assert!(!inside_workspace(&dir.join("escape"), &dir));
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn gis_and_code_have_distinct_threads_sandboxes_tools_and_histories() {
        let (mut c, out) = client();
        c.ask(Mode::Gis, "Buffer my roads".into(), "GIS context".into());
        let start = out.recv().unwrap();
        assert_eq!(start["method"], "thread/start");
        assert_eq!(start["params"]["sandbox"], "read-only");
        assert_eq!(start["params"]["approvalPolicy"], "never");
        assert_eq!(start["params"]["config"]["features.shell_tool"], false);
        let specs = start["params"]["dynamicTools"].as_array().unwrap();
        assert!(specs.iter().any(|s| s["name"] == "run_geoprocessing"));
        assert!(!specs.iter().any(|s| s["name"] == "run_console"));
        reply(&mut c, &start, json!({"thread":{"id":"gis"}}));
        let turn = out.recv().unwrap();
        assert_eq!(turn["params"]["threadId"], "gis");
        c.receive(json!({"method":"item/completed","params":{"threadId":"gis","item":{"type":"agentMessage","text":"Your GIS answer"}}}));
        c.receive(json!({"method":"turn/completed","params":{"threadId":"gis","turn":{"status":"completed"}}}));
        c.ask(Mode::Code, "Add a new algorithm".into(), String::new());
        let code = out.recv().unwrap();
        assert_eq!(code["method"], "thread/start");
        assert!(code["params"].get("dynamicTools").is_none());
        assert_eq!(code["params"]["approvalPolicy"], "untrusted");
        assert_eq!(code["params"]["sandbox"], "read-only");
        assert_eq!(code["params"]["config"]["features.shell_tool"], true);
        reply(&mut c, &code, json!({"thread":{"id":"code"}}));
        assert_eq!(out.recv().unwrap()["params"]["threadId"], "code");
        assert!(c.conversations[0]
            .messages
            .iter()
            .any(|(_, t)| t == "Your GIS answer"));
        assert!(!c.conversations[1]
            .messages
            .iter()
            .any(|(_, t)| t == "Your GIS answer"));
        c.receive(json!({"method":"turn/completed","params":{"threadId":"code","turn":{"status":"completed"}}}));
        c.ask(
            Mode::Gis,
            "Calculate NDVI".into(),
            "updated GIS context".into(),
        );
        assert_eq!(out.recv().unwrap()["params"]["threadId"], "gis");
    }
    #[test]
    fn gis_writes_wait_for_approval_and_shell_requests_are_declined() {
        let (mut c, out) = client();
        c.conversations[0].thread = Some("gis".into());
        assert!(c.receive(json!({"id":"w1","method":"item/tool/call","params":{"threadId":"gis","callId":"c1","tool":"run_geoprocessing","arguments":{"tool_id":"buffer","layer_id":1}}})).is_empty());
        assert_eq!(c.approvals.len(), 1);
        assert!(out.try_recv().is_err());
        c.decide(0, false);
        let declined = out.recv().unwrap();
        assert_eq!(declined["id"], "w1");
        assert_eq!(declined["result"]["success"], false);
        let calls=c.receive(json!({"id":"r1","method":"item/tool/call","params":{"threadId":"gis","callId":"c2","tool":"list_layers","arguments":{}}}));
        assert_eq!(calls.len(), 1);
        c.complete_tool(&ToolResult::ok(&calls[0], "layers"));
        assert_eq!(
            out.recv().unwrap()["result"]["contentItems"][0]["text"],
            "layers"
        );
        c.receive(json!({"id":"s1","method":"item/commandExecution/requestApproval","params":{"threadId":"gis","command":"touch bad"}}));
        assert_eq!(out.recv().unwrap()["result"]["decision"], "decline");
        c.receive(json!({"id":"s2","method":"item/tool/call","params":{"threadId":"gis","callId":"c3","tool":"run_console","arguments":{}}}));
        assert_eq!(out.recv().unwrap()["result"]["success"], false);
    }
    #[test]
    fn code_approvals_show_changes_and_use_the_matching_rpc_id() {
        let (mut c, out) = client();
        c.conversations[1].thread = Some("code".into());
        c.receive(json!({"method":"item/started","params":{"threadId":"code","item":{"id":"patch1","type":"fileChange","changes":[{"path":"src/tools.rs","diff":"+ a new tool"}]}}}));
        c.receive(json!({"id":83,"method":"item/fileChange/requestApproval","params":{"threadId":"code","itemId":"patch1","reason":"Add algorithm"}}));
        assert!(c.approvals[0].detail.contains("a new tool"));
        assert_eq!(c.approvals[0].mode, Mode::Code);
        assert!(c.approvals[0].call.is_none());
        c.decide(0, true);
        let accepted = out.recv().unwrap();
        assert_eq!(accepted["id"], 83);
        assert_eq!(accepted["result"]["decision"], "accept");
        assert!(c.conversations[0].messages.is_empty());
    }
    #[test]
    fn managed_login_accepts_only_official_urls_and_checks_account_after_completion() {
        let (mut c, out) = client();
        c.connected = false;
        c.pending.insert(1, Pending::Login);
        c.receive(
            json!({"id":1,"result":{"loginId":"login1","authUrl":"https://evil.example/login"}}),
        );
        assert!(c.error.is_some());
        assert!(c.browser_url.is_none());
        c.pending.insert(2, Pending::Login);
        c.receive(json!({"id":2,"result":{"loginId":"login2","authUrl":"https://auth.openai.com/oauth/authorize?state=test"}}));
        assert!(c
            .browser_url
            .as_ref()
            .unwrap()
            .starts_with("https://auth.openai.com/"));
        c.receive(json!({"method":"account/login/completed","params":{"success":true,"loginId":"login2"}}));
        let account = out.recv().unwrap();
        assert_eq!(account["method"], "account/read");
        reply(
            &mut c,
            &account,
            json!({"account":{"type":"chatgpt","email":"person@example.test"}}),
        );
        assert!(c.connected);
        assert!(!c.login_pending);
        assert!(c.login_url.is_none());
    }
    #[test]
    fn disconnect_and_cancel_remove_live_state_without_logging_out_of_codex() {
        let (mut c, out) = client();
        c.login_id = Some("login".into());
        c.cancel_login();
        assert_eq!(out.recv().unwrap()["method"], "account/login/cancel");
        c.conversations[0].thread = Some("gis".into());
        c.conversations[1].thread = Some("code".into());
        c.disconnect();
        assert!(!c.connected);
        assert!(c.transport.is_none());
        assert!(c.conversations.iter().all(|t| t.thread.is_none()));
    }
}
