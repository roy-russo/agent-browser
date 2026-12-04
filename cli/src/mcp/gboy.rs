//! gboy's additions to the MCP server.
//!
//! gboy is an Electron browser whose agents each work in a pane of their own. Its provider plugin gives a
//! session one pane, so the session is the agent's identity: an agent that chose its own session name would
//! share, or take, another agent's pane. The `gboy` tools profile therefore fixes the session to the one the
//! server was started with, and lists only tools that work in a pane the user can see.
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
        "Use the typed agent_browser_* tools to drive your own pane in gboy, a browser the user is watching. Active MCP tools profile(s): {}. You have one pane and one page; the session is fixed, so tools take no session argument. Prefer agent_browser_snapshot after navigation to obtain stable element refs before clicking or typing. agent_browser_open can return before the page has loaded: follow it with agent_browser_wait_for_load. Waiting tools accept timeoutMs (positive integer, maximum milliseconds to wait for the tool call).",
        profile_names.join(", ")
    )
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

    #[test]
    fn initialize_does_not_offer_a_session() {
        let result = initialize_result(None, &gboy());
        let text = result["instructions"].as_str().unwrap();
        assert!(text.contains("the session is fixed"));
        assert!(!text.contains("isolated browser session name"));
        assert!(!text.contains("agent_browser_flow_run"));
        assert!(!text.contains("agent_browser_tools_profiles"));
    }
}
