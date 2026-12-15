//! The OzFPA tools over newline-delimited MCP stdio.

use std::{
    io::{self, BufRead, Read, Write},
    path::Path,
};

use indexmap::IndexMap;
use serde::Serialize;
use serde_json::{Value, json, value::RawValue};

use crate::{inputs::space, mcp_tools, mcp_workspace::Workspace, python_text::quote};

const MODERN: &str = "2026-07-28";
const LEGACY: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const SUPPORTED: [&str; 5] = [MODERN, LEGACY[0], LEGACY[1], LEGACY[2], LEGACY[3]];
const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const INFO_KEY: &str = "io.modelcontextprotocol/serverInfo";
const MAX_REQUEST_BYTES: usize = 8 * 1024 * 1024;
const MAX_DEPTH: usize = 1_000;
const MAX_INTEGER_DIGITS: usize = 4_300;

pub(crate) type Fields<'a> = IndexMap<String, &'a RawValue>;

pub(crate) fn object(value: &RawValue) -> Option<Fields<'_>> {
    serde_json::from_str(value.get()).ok()
}

pub(crate) fn string(value: Option<&RawValue>) -> Option<String> {
    serde_json::from_str(value?.get()).ok()
}

pub(crate) fn integer(value: &str) -> bool {
    let digits = value.strip_prefix('-').unwrap_or(value);
    !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
}

fn repr(value: Option<&RawValue>) -> String {
    fn show(value: &Value) -> String {
        match value {
            Value::String(text) => quote(text),
            Value::Bool(true) => "True".into(),
            Value::Bool(false) => "False".into(),
            Value::Null => "None".into(),
            Value::Array(items) => format!(
                "[{}]",
                items.iter().map(show).collect::<Vec<_>>().join(", ")
            ),
            Value::Object(items) => format!(
                "{{{}}}",
                items
                    .iter()
                    .map(|(key, item)| { format!("{}: {}", quote(key), show(item)) })
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Value::Number(number) => number.to_string(),
        }
    }
    let Some(raw) = value else {
        return "None".into();
    };
    serde_json::from_str::<Value>(raw.get()).map_or_else(|_| raw.get().into(), |value| show(&value))
}

#[derive(Serialize)]
struct Reply<'a> {
    jsonrpc: &'static str,
    id: Option<&'a RawValue>,
    #[serde(flatten)]
    body: Value,
}

impl<'a> Reply<'a> {
    fn new(id: Option<&'a RawValue>, body: Value) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            body,
        }
    }

    fn error(id: Option<&'a RawValue>, code: i32, message: impl Into<String>) -> Self {
        Self::new(
            id,
            json!({"error": {"code": code, "message": message.into()}}),
        )
    }

    fn parse_error() -> Self {
        Self::error(None, -32700, "message is not valid JSON")
    }

    fn invalid_request(id: Option<&'a RawValue>) -> Self {
        Self::error(id, -32600, "not a JSON-RPC 2.0 request")
    }
}

/// A stdio MCP server for a single workspace directory.
pub struct McpServer {
    workspace: Workspace,
    tools: Value,
}

impl McpServer {
    /// Open the workspace once. All tool file requests are relative to it.
    pub fn open(folder: impl AsRef<Path>) -> io::Result<Self> {
        Ok(Self {
            workspace: Workspace::open(folder.as_ref())?,
            tools: serde_json::from_str(include_str!("mcp-tools.json"))
                .map_err(io::Error::other)?,
        })
    }

    /// Respond until EOF, writing and flushing each response on its own line.
    ///
    /// Malformed requests and frames over 8 MiB produce a JSON-RPC parse error.
    pub fn serve(&self, mut input: impl BufRead, mut output: impl Write) -> io::Result<()> {
        let mut line = Vec::new();
        loop {
            if input
                .by_ref()
                .take((MAX_REQUEST_BYTES + 1) as u64)
                .read_until(b'\n', &mut line)?
                == 0
            {
                return Ok(());
            }
            let reply = if line.len() > MAX_REQUEST_BYTES {
                if !line.ends_with(b"\n") {
                    input.skip_until(b'\n')?;
                }
                Some(Reply::parse_error())
            } else {
                self.respond(&line)
            };
            if let Some(reply) = reply {
                serde_json::to_writer(&mut output, &reply).map_err(io::Error::other)?;
                output.write_all(b"\n")?;
                output.flush()?;
            }
            line.clear();
        }
    }

    fn respond<'a>(&self, line: &'a [u8]) -> Option<Reply<'a>> {
        let Ok(text) = std::str::from_utf8(line) else {
            return Some(Reply::parse_error());
        };
        if text.trim_matches(space).is_empty() {
            return None;
        }
        let Ok(raw) = serde_json::from_str::<&RawValue>(text) else {
            return Some(Reply::parse_error());
        };
        if !json_limits(raw.get()) {
            return Some(Reply::parse_error());
        }
        let Some(message) = object(raw) else {
            return Some(Reply::invalid_request(None));
        };
        let id = message
            .get("id")
            .copied()
            .filter(|raw| raw.get().starts_with('"') || integer(raw.get()));
        let Some(method) = string(message.get("method").copied()) else {
            return Some(Reply::invalid_request(id));
        };
        if string(message.get("jsonrpc").copied()).as_deref() != Some("2.0") {
            return Some(Reply::invalid_request(id));
        }
        if !message.contains_key("id") {
            return None;
        }
        let Some(id) = id else {
            return Some(Reply::error(
                None,
                -32600,
                "id must be a string or an integer",
            ));
        };
        let params = match message.get("params") {
            None => Fields::new(),
            Some(raw) => match object(raw) {
                Some(fields) => fields,
                None => return Some(Reply::error(Some(id), -32602, "params must be an object")),
            },
        };
        Some(self.answer(id, &method, &params))
    }

    fn requested_version<'a>(
        id: &'a RawValue,
        params: &Fields<'_>,
    ) -> Result<Option<String>, Reply<'a>> {
        let meta = params.get("_meta").and_then(|value| object(value));
        let asked = meta
            .as_ref()
            .and_then(|fields| fields.get(VERSION_KEY))
            .copied()
            .filter(|raw| raw.get() != "null");
        let version = string(asked);
        if asked.is_some()
            && !version
                .as_deref()
                .is_some_and(|given| SUPPORTED.contains(&given))
        {
            return Err(Reply::new(
                Some(id),
                json!({"error": {
                    "code": -32022,
                    "message": "Unsupported protocol version",
                    "data": {"supported": SUPPORTED, "requested": version.unwrap_or_else(|| repr(asked))}
                }}),
            ));
        }
        Ok(version)
    }

    fn answer<'a>(&self, id: &'a RawValue, method: &str, params: &Fields<'_>) -> Reply<'a> {
        let version = match Self::requested_version(id, params) {
            Ok(version) => version,
            Err(reply) => return reply,
        };
        let server_info = || json!({"name": "openfpa", "version": env!("CARGO_PKG_VERSION")});
        let mut result = match method {
            "initialize" => {
                let wanted = string(params.get("protocolVersion").copied());
                let protocol = wanted
                    .as_deref()
                    .filter(|value| LEGACY.contains(value))
                    .unwrap_or(LEGACY[0]);
                json!({"protocolVersion": protocol, "capabilities": {"tools": {}}, "serverInfo": server_info()})
            }
            "server/discover" => json!({
                "supportedVersions": SUPPORTED,
                "capabilities": {"tools": {}},
                "_meta": {(INFO_KEY): server_info()},
            }),
            "ping" => json!({}),
            "tools/list" => json!({"tools": self.tools}),
            "tools/call" => match self.tool(params) {
                Ok(result) => result,
                Err(message) => return Reply::error(Some(id), -32602, message),
            },
            _ => return Reply::error(Some(id), -32601, format!("method not found: {method}")),
        };
        if version.as_deref() == Some(MODERN) || method == "server/discover" {
            result["resultType"] = json!("complete");
            if matches!(method, "server/discover" | "tools/list") {
                result["ttlMs"] = json!(0);
                result["cacheScope"] = json!("public");
            }
        }
        Reply::new(Some(id), json!({"result": result}))
    }

    fn tool(&self, params: &Fields<'_>) -> Result<Value, String> {
        let name = params.get("name").copied();
        let tool = string(name).ok_or_else(|| format!("unknown tool: {}", repr(name)))?;
        let spec = self
            .tools
            .as_array()
            .expect("MCP tool schemas form a list")
            .iter()
            .find(|spec| spec["name"].as_str() == Some(tool.as_str()))
            .ok_or_else(|| format!("unknown tool: {}", quote(&tool)))?;
        let args = match params.get("arguments") {
            None => Fields::new(),
            Some(raw) => object(raw).ok_or("arguments must be an object")?,
        };
        let properties = &spec["inputSchema"]["properties"];
        let mut unknown: Vec<_> = args
            .keys()
            .map(String::as_str)
            .filter(|key| properties.get(key).is_none())
            .collect();
        let result = if unknown.is_empty() {
            mcp_tools::run(&self.workspace, &tool, &args)
        } else {
            unknown.sort_unstable();
            Err(format!(
                "arguments have unknown keys: [{}]",
                unknown
                    .into_iter()
                    .map(quote)
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        };
        Ok(match result {
            Ok(data) => json!({
                "content": [{"type": "text", "text": data.to_string()}],
                "structuredContent": data,
            }),
            Err(message) => {
                json!({"content": [{"type": "text", "text": message}], "isError": true})
            }
        })
    }
}

// Raw JSON preserves large integer IDs and lets the tool read object keys in
// input order. Check the numeric and depth bounds before interpreting fields.
fn json_limits(text: &str) -> bool {
    let bytes = text.as_bytes();
    let (mut at, mut depth) = (0, 0);
    while at < bytes.len() {
        match bytes[at] {
            b'"' => {
                at += 1;
                while bytes[at] != b'"' {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
                at += 1;
            }
            b'{' | b'[' => {
                depth += 1;
                if depth > MAX_DEPTH {
                    return false;
                }
                at += 1;
            }
            b'}' | b']' => {
                depth -= 1;
                at += 1;
            }
            b'-' | b'0'..=b'9' => {
                let start = at;
                while bytes.get(at).is_some_and(|&byte| {
                    byte.is_ascii_digit() || matches!(byte, b'-' | b'+' | b'.' | b'e' | b'E')
                }) {
                    at += 1;
                }
                let number = &text[start..at];
                if integer(number) {
                    if number.trim_start_matches('-').len() > MAX_INTEGER_DIGITS {
                        return false;
                    }
                } else if !number.parse::<f64>().is_ok_and(f64::is_finite) {
                    return false;
                }
            }
            _ => at += 1,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_message_leaves_the_next_request_intact() {
        let dir = tempfile::tempdir().unwrap();
        let mut input = vec![b' '; MAX_REQUEST_BYTES + 2];
        input.extend_from_slice(b"\n{\"jsonrpc\":\"2.0\",\"id\":\"next\",\"method\":\"ping\"}\n");
        let mut output = Vec::new();
        McpServer::open(dir.path())
            .unwrap()
            .serve(input.as_slice(), &mut output)
            .unwrap();
        let replies: Vec<Value> = output
            .split(|&byte| byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_slice(line).unwrap())
            .collect();
        assert_eq!(replies.len(), 2);
        assert_eq!(replies[0]["error"]["code"], -32700);
        assert_eq!(
            replies[1],
            json!({"jsonrpc": "2.0", "id": "next", "result": {}})
        );
    }
}
