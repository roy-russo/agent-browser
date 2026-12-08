//! gboy's additions to the MCP server.
//!
//! gboy is an Electron browser whose agents each work in a pane of their own. Its provider plugin gives a
//! session one pane, so the session is the agent's identity: an agent that chose its own session name would
//! share, or take, another agent's pane. The `gboy` tools profile therefore fixes the session to the one the
//! server was started with, and lists only tools that work in a pane the user can see.
//!
//! The profile also lists gboy's own tools. The server knows none of them: it asks gboy's provider plugin which
//! tools gboy declares and passes each call to it, with the session's name. The tools themselves are JavaScript
//! in gboy, so a new tool needs no change here.
//!
//! Everything gboy adds is in this file, so a rebase onto upstream touches only the few lines of `mcp.rs`
//! that call into it.

use super::*;

/// The tools an agent gets in a gboy pane. Left out of `core` on purpose:
/// - `read` and the flow tools, which fetch over the CLI's own HTTP client, outside the pane and without the
///   browser's sign-ins;
/// - the tab tools, because Electron refuses `Target.createTarget` and a session has one page;
/// - `tools_profiles`, which describes startup profiles an agent in gboy cannot choose.
pub(super) const GBOY_PROFILE_TOOLS: &[&str] = &[
    TOOL_OPEN,
    TOOL_SNAPSHOT,
    TOOL_BACK,
    TOOL_FORWARD,
    TOOL_RELOAD,
    TOOL_CLICK,
    TOOL_FILL,
    TOOL_TYPE,
    TOOL_PRESS,
    TOOL_CHECK,
    TOOL_UNCHECK,
    TOOL_SELECT,
    TOOL_SCROLL,
    TOOL_WAIT_MS,
    TOOL_WAIT_FOR_SELECTOR,
    TOOL_WAIT_FOR_TEXT,
    TOOL_WAIT_FOR_LOAD,
    TOOL_SCREENSHOT,
    TOOL_GET_TEXT,
    TOOL_GET_URL,
    TOOL_GET_TITLE,
    TOOL_EVAL,
    TOOL_CLOSE,
];

pub(super) const GBOY_PROFILE_DESCRIPTION: &str = "For agents in gboy's panes: driving and reading the one page of the agent's own pane. The session is fixed to the one the server was started with.";

/// Arguments that choose which daemon a call reaches. With the session fixed they are neither listed nor
/// accepted.
const PINNED_ARGUMENTS: &[&str] = &["session", "namespace"];

/// The same choice made through `extraArgs`.
const PINNED_FLAGS: &[&str] = &["--session", "--namespace"];

/// Restrict the schema used for both listing and validating calls.
pub(super) fn restrict_schema(tool: &mut Value) {
    let close = tool["name"] == TOOL_CLOSE;
    if let Some(props) = tool
        .pointer_mut("/inputSchema/properties")
        .and_then(Value::as_object_mut)
    {
        if close {
            props.remove("all");
        }
        for key in PINNED_ARGUMENTS {
            props.remove(*key);
        }
    }
}

/// Refuses a call that names a session or namespace, as an argument or inside `extraArgs`.
pub(super) fn reject_pinned_arguments(arguments: &Value) -> Result<(), ProtocolError> {
    let Some(args) = arguments.as_object() else {
        return Ok(());
    };
    if let Some(key) = PINNED_ARGUMENTS.iter().find(|key| args.contains_key(**key)) {
        return Err(ProtocolError::invalid_params(format!(
            "This server's session is fixed: each agent has one pane of its own. Call the tool without `{key}`."
        )));
    }
    let extra = args
        .get("extraArgs")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    for token in extra.iter().filter_map(Value::as_str) {
        let name = global_flag_name(token);
        if PINNED_FLAGS.contains(&name) {
            return Err(ProtocolError::invalid_params(format!(
                "This server's session is fixed: each agent has one pane of its own. Call the tool without `{name}` in extraArgs."
            )));
        }
    }
    Ok(())
}

/// What the server tells a client at `initialize` when the session is fixed.
pub(super) fn instructions(profile_names: &[&'static str]) -> String {
    format!(
        "Your browser window in gboy: this is a browser made for agents, and this window is dedicated to you (no more windows can be opened). It is signed in to Roy's real accounts so that you can work with real data: prices, what is in the basket, delivery times and so on.\nWorking rules:\n- There are no special restrictions other than using your judgment.\n- Adding to the basket is allowed only if it is part of the instructions you were given.\n- If a CAPTCHA or a sign-in request appears, stop and report, with a full summary of everything done so far.\n- An open window takes up the Mac's memory: close it when you no longer need it.\n\nUse the typed agent_browser_* tools to drive your own pane (this window) in gboy, a browser the user is watching. Active MCP tools profile(s): {}. You have one pane and one page; the session is fixed, so tools take no session argument. Prefer agent_browser_snapshot after navigation to obtain stable element refs before clicking or typing. agent_browser_open can return before the page has loaded: follow it with agent_browser_wait_for_load. Waiting tools accept timeoutMs (positive integer, maximum milliseconds to wait for the tool call).",
        profile_names.join(", ")
    )
}

// ---------------------------------------------------------------- gboy's own tools

/// The plugin that answers for gboy: the provider named by AGENT_BROWSER_PROVIDER, from AGENT_BROWSER_PLUGINS.
const PROVIDER_ENV: &str = "AGENT_BROWSER_PROVIDER";
const PLUGINS_ENV: &str = "AGENT_BROWSER_PLUGINS";
const SESSION_ENV: &str = "AGENT_BROWSER_SESSION";
/// Asking which tools gboy has reads files only.
const LIST_TIMEOUT_MS: u64 = 10_000;
/// A tool may read several pages at a human pace.
const CALL_TIMEOUT_MS: u64 = 10 * 60 * 1000;

/// The tools gboy declared, kept once a list came back.
static OWN_TOOLS: Mutex<Option<Vec<Value>>> = Mutex::new(None);

struct Plugin {
    command: String,
    args: Vec<String>,
}

/// The entry named `provider` in an AGENT_BROWSER_PLUGINS value.
fn plugin_from(plugins: &str, provider: &str) -> Option<Plugin> {
    let list: Value = serde_json::from_str(plugins).ok()?;
    let entry = list
        .as_array()?
        .iter()
        .find(|p| p.get("name").and_then(Value::as_str) == Some(provider))?;
    Some(Plugin {
        command: entry.get("command")?.as_str()?.to_string(),
        args: entry
            .get("args")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
            .unwrap_or_default(),
    })
}

fn gboy_plugin() -> Option<Plugin> {
    let provider = env::var(PROVIDER_ENV).ok()?;
    plugin_from(&env::var(PLUGINS_ENV).ok()?, &provider)
}

/// One message to the plugin and its `data`, in agent-browser's plugin protocol (one JSON in, one JSON out).
fn ask(plugin: &Plugin, request_type: &str, request: Value, timeout_ms: u64) -> Result<Value, String> {
    let message = json!({
        "protocol": crate::plugins::PROTOCOL_VERSION,
        "type": request_type,
        "capability": crate::plugins::CAPABILITY_COMMAND_RUN,
        "request": request,
    });
    let mut command = Command::new(&plugin.command);
    command.args(&plugin.args);
    let run = run_command(command, Some(message.to_string()), timeout_ms)?;
    let answer: Value = serde_json::from_str(run.stdout.trim())
        .map_err(|_| format!("gboy's plugin gave no answer it could read: {}", run.stdout.trim()))?;
    if answer.get("success").and_then(Value::as_bool) != Some(true) {
        return Err(answer
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("gboy's plugin failed")
            .to_string());
    }
    Ok(answer.get("data").cloned().unwrap_or(Value::Null))
}

/// The declarations gboy gave, shaped as MCP tools. A name that is one of agent-browser's own is left out, so
/// gboy can never take an upstream tool's place.
fn declared_tools(data: &Value) -> Vec<Value> {
    data.get("tools")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|t| {
                    let name = t.get("name")?.as_str()?;
                    if name.starts_with("agent_browser_") || find_tool(name).is_some() {
                        return None;
                    }
                    Some(json!({
                        "name": name,
                        "title": t.get("title").cloned().unwrap_or_else(|| json!(name)),
                        "description": t.get("description").cloned().unwrap_or_else(|| json!("")),
                        "inputSchema": t.get("inputSchema").cloned().unwrap_or_else(|| json!({ "type": "object", "properties": {} })),
                        "annotations": t.get("annotations").cloned().unwrap_or_else(|| json!({ "readOnlyHint": false, "openWorldHint": true })),
                    }))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// gboy's own tools, asked of its plugin the first time and kept. Without the plugin, or when it cannot answer,
/// the list is empty and is asked again next time.
pub(super) fn own_tools() -> Vec<Value> {
    if let Some(kept) = OWN_TOOLS.lock().ok().and_then(|k| k.clone()) {
        return kept;
    }
    let Some(plugin) = gboy_plugin() else {
        return Vec::new();
    };
    match ask(&plugin, "tools", json!({}), LIST_TIMEOUT_MS) {
        Ok(data) => {
            let tools = declared_tools(&data);
            if let Ok(mut kept) = OWN_TOOLS.lock() {
                *kept = Some(tools.clone());
            }
            tools
        }
        Err(_) => Vec::new(),
    }
}

/// The tool's own arguments, without the shared ones every tool accepts.
fn own_arguments(arguments: &Value) -> Value {
    let own = arguments
        .as_object()
        .map(|args| {
            args.iter()
                .filter(|(key, _)| !SHARED_ARGUMENTS.contains(&key.as_str()))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect()
        })
        .unwrap_or_default();
    Value::Object(own)
}

fn text_result(text: String, is_error: bool) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "isError": is_error })
}

/// Runs one of gboy's own tools, or answers `None` for a name gboy did not declare.
pub(super) fn call_own_tool(name: &str, arguments: &Value) -> Option<Result<Value, ProtocolError>> {
    let definition = own_tools().into_iter().find(|t| t["name"] == name)?;
    Some(call_declared(name, &definition, arguments))
}

fn call_declared(name: &str, definition: &Value, arguments: &Value) -> Result<Value, ProtocolError> {
    reject_pinned_arguments(arguments)?;
    reject_unknown_arguments(name, definition, arguments)?;
    reject_invalid_enum_values(definition, arguments)?;
    let Some(plugin) = gboy_plugin() else {
        return Ok(text_result(format!("{name} needs gboy's plugin, which gboy's agent-browser/mcp.sh sets up."), true));
    };
    // gboy's tools work in the session's pane: make sure it has one, as any other tool would.
    let pane = run_cli(&["get".to_string(), "url".to_string()], None, 60_000)
        .map(tool_result_from_run)
        .map_err(|e| ProtocolError::invalid_params(e))?;
    if pane["isError"] == true {
        return Ok(pane);
    }
    let request = json!({
        "session": env::var(SESSION_ENV).unwrap_or_else(|_| "default".to_string()),
        "name": name,
        "arguments": own_arguments(arguments),
    });
    Ok(match ask(&plugin, "tool", request, CALL_TIMEOUT_MS) {
        Ok(data) => text_result(
            data.get("text").and_then(Value::as_str).map(String::from).unwrap_or_else(|| data.to_string()),
            false,
        ),
        Err(error) => text_result(format!("Error: {error}"), true),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gboy() -> McpConfig {
        McpConfig::from_profiles(vec![ToolProfile::Gboy])
    }

    #[test]
    fn the_profile_parses_and_pins_the_session() {
        let config = parse_mcp_config(&["--tools".into(), "gboy".into()]).unwrap();
        assert_eq!(config.profile_names(), vec!["gboy"]);
        assert!(config.pins_session());
        assert!(!McpConfig::core().pins_session());
        assert!(!McpConfig::all().pins_session());
    }

    #[test]
    fn the_profile_lists_pane_tools_only() {
        let config = gboy();
        assert!(config.allows(TOOL_OPEN));
        assert!(config.allows(TOOL_EVAL));
        for absent in [
            TOOL_READ,
            TOOL_FLOW_RUN,
            TOOL_TAB_NEW,
            TOOL_TOOLS_PROFILES,
            TOOL_AUTH_LOGIN,
            TOOL_SESSION,
            TOOL_PLUGIN_RUN,
            TOOL_CONFIRM,
        ] {
            assert!(!config.allows(absent), "{absent}");
        }
    }

    #[test]
    fn listed_tools_have_no_session_argument() {
        let listed = tools_for_config(&gboy());
        assert_eq!(listed.len(), GBOY_PROFILE_TOOLS.len());
        for tool in &listed {
            let props = tool["inputSchema"]["properties"].as_object().unwrap();
            assert!(!props.contains_key("session"), "{}", tool["name"]);
            assert!(!props.contains_key("namespace"), "{}", tool["name"]);
        }
        // Other profiles keep it.
        let core = tools_for_config(&McpConfig::core());
        assert!(core
            .iter()
            .all(|tool| tool["inputSchema"]["properties"]["session"].is_object()));
    }

    #[test]
    fn close_is_limited_to_the_current_pane() {
        let close = tools_for_config(&gboy())
            .into_iter()
            .find(|t| t["name"] == TOOL_CLOSE)
            .unwrap();
        assert!(close.pointer("/inputSchema/properties/all").is_none());
        assert!(find_tool(TOOL_CLOSE)
            .unwrap()
            .pointer("/inputSchema/properties/all")
            .is_some());
        let err = call_tool(
            Some(&json!({ "name": TOOL_CLOSE, "arguments": { "all": true } })),
            &gboy(),
        )
        .unwrap_err();
        assert!(err.message.contains("all"));
    }

    #[test]
    fn a_call_that_names_a_session_is_refused() {
        for arguments in [
            json!({ "session": "claude-agent" }),
            json!({ "namespace": "other" }),
            json!({ "extraArgs": ["--session", "claude-agent"] }),
            json!({ "extraArgs": ["--session=claude-agent"] }),
            json!({ "extraArgs": ["--namespace=other"] }),
        ] {
            let err = call_tool(
                Some(&json!({ "name": TOOL_GET_URL, "arguments": arguments })),
                &gboy(),
            )
            .unwrap_err();
            assert!(err.message.contains("session is fixed"), "{}", err.message);
        }
    }

    #[test]
    fn a_call_without_a_session_reaches_the_cli() {
        RECORDED_ARGV.with(|r| *r.borrow_mut() = Some(Vec::new()));
        call_tool(
            Some(&json!({ "name": TOOL_GET_URL, "arguments": {} })),
            &gboy(),
        )
        .unwrap();
        let argv = RECORDED_ARGV.with(|r| r.borrow_mut().take().unwrap_or_default());
        assert_eq!(argv.len(), 1);
        assert!(!argv[0].iter().any(|arg| arg == "--session"));
    }

    fn fake_plugin(answer: &str) -> Plugin {
        Plugin {
            command: "sh".to_string(),
            args: vec!["-c".to_string(), format!("cat >/dev/null; printf '%s' '{answer}'")],
        }
    }

    #[test]
    fn the_plugin_is_found_by_the_provider_name() {
        let plugins = r#"[{"name":"other","command":"x"},{"name":"gboy","command":"node","args":["/p/gboy-provider.mjs"]}]"#;
        let plugin = plugin_from(plugins, "gboy").unwrap();
        assert_eq!(plugin.command, "node");
        assert_eq!(plugin.args, vec!["/p/gboy-provider.mjs"]);
        assert!(plugin_from(plugins, "none").is_none());
        assert!(plugin_from("not json", "gboy").is_none());
    }

    #[test]
    fn declared_tools_are_listed_and_cannot_take_an_upstream_name() {
        let plugin = fake_plugin(r#"{"protocol":"agent-browser.plugin.v1","success":true,"data":{"tools":[{"name":"picture_ask","description":"d","inputSchema":{"type":"object","properties":{"question":{"type":"string"}},"required":["question"]}},{"name":"agent_browser_click"},{"name":"agent_browser_mine"}]}}"#);
        let tools = declared_tools(&ask(&plugin, "tools", json!({}), 5_000).unwrap());
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["name"], "picture_ask");
        assert_eq!(tools[0]["inputSchema"]["required"], json!(["question"]));
    }

    #[test]
    fn a_plugin_failure_is_its_message() {
        let plugin = fake_plugin(r#"{"protocol":"agent-browser.plugin.v1","success":false,"error":"gboy is closed"}"#);
        assert_eq!(ask(&plugin, "tool", json!({}), 5_000).unwrap_err(), "gboy is closed");
        let plugin = fake_plugin("nonsense");
        assert!(ask(&plugin, "tool", json!({}), 5_000).unwrap_err().contains("nonsense"));
    }

    #[test]
    fn a_declared_tool_checks_its_arguments() {
        let definition = json!({ "name": "t", "inputSchema": { "type": "object", "properties": { "query": { "type": "string" }, "via": { "type": "string", "enum": ["fetch", "tab"] } } } });
        let err = call_declared("t", &definition, &json!({ "colour": "red" })).unwrap_err();
        assert!(err.message.contains("colour"), "{}", err.message);
        let err = call_declared("t", &definition, &json!({ "session": "other" })).unwrap_err();
        assert!(err.message.contains("session is fixed"), "{}", err.message);
        let err = call_declared("t", &definition, &json!({ "via": "post" })).unwrap_err();
        assert!(err.message.contains("via"), "{}", err.message);
        assert_eq!(
            own_arguments(&json!({ "query": "x", "timeoutMs": 5, "page": 2 })),
            json!({ "query": "x", "page": 2 })
        );
    }

    #[test]
    fn initialize_does_not_offer_a_session() {
        let result = initialize_result(None, &gboy());
        let text = result["instructions"].as_str().unwrap();
        assert!(text.contains("the session is fixed"));
        assert!(text.contains("signed in to Roy's real accounts"));
        assert!(text.contains("stop and report"));
        assert!(text.contains("close it when you no longer need it"));
        assert!(!text.contains("isolated browser session name"));
        assert!(!text.contains("agent_browser_flow_run"));
        assert!(!text.contains("agent_browser_tools_profiles"));
    }
}
