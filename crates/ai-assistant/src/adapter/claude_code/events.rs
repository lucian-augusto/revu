//! Reading `claude --output-format stream-json`: one JSON object a line.
//! Everything in it may echo the pull request, so it is never trusted:
//! texts are cleaned where they are drawn, and what revu acts on (the
//! session id, the tools) is checked.

use std::path::Path;

use serde_json::Value;

use crate::adapter::workdir::detail;

/// What one line says, as far as revu cares.
#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    /// The session began: its id, the tools the agent has, and its
    /// permission mode. Each is `None` when the line doesn't say, so a
    /// report that leaves one out fails revu's check instead of passing it.
    Init {
        session_id: Option<String>,
        tools: Option<Vec<String>>,
        permission_mode: Option<String>,
    },
    Text(String),
    ToolUse {
        tool: String,
        detail: String,
    },
    /// The turn ended.
    Result {
        /// `success`, or what stopped it (`error_max_budget_usd`…).
        subtype: String,
        is_error: bool,
        turns: Option<u32>,
        cost_usd: Option<f64>,
        /// What the agent said last, or why it failed.
        message: Option<String>,
    },
}

/// What a line says. A line that isn't JSON, or says nothing revu uses
/// (tool results, system notes), gives nothing.
pub fn parse(line: &str, workdir: &Path) -> Vec<Line> {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(str::to_owned);
    match value.get("type").and_then(Value::as_str) {
        Some("system") if value.get("subtype").and_then(Value::as_str) == Some("init") => {
            let tools = value.get("tools").and_then(Value::as_array).map(|tools| {
                tools
                    .iter()
                    .map(|t| t.as_str().unwrap_or("(not a name)").to_owned())
                    .collect()
            });
            vec![Line::Init {
                session_id: text(&value, "session_id"),
                tools,
                permission_mode: text(&value, "permissionMode"),
            }]
        }
        Some("assistant") => value
            .pointer("/message/content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|block| match block.get("type").and_then(Value::as_str) {
                Some("text") => text(block, "text")
                    .filter(|t| !t.trim().is_empty())
                    .map(Line::Text),
                Some("tool_use") => Some(Line::ToolUse {
                    tool: text(block, "name").unwrap_or_default(),
                    detail: detail(block.get("input").unwrap_or(&Value::Null), workdir),
                }),
                _ => None,
            })
            .collect(),
        Some("result") => vec![Line::Result {
            subtype: text(&value, "subtype").unwrap_or_default(),
            is_error: value
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            turns: value
                .get("num_turns")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok()),
            cost_usd: value.get("total_cost_usd").and_then(Value::as_f64),
            message: text(&value, "result"),
        }],
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::workdir::MAX_DETAIL_CHARS;

    const DIR: &str = "/work/revu-x";

    fn one(line: &str) -> Line {
        let mut lines = parse(line, Path::new(DIR));
        assert_eq!(lines.len(), 1, "{line}");
        lines.remove(0)
    }

    #[test]
    fn the_start_names_the_session_and_its_tools() {
        assert_eq!(
            one(
                r#"{"type":"system","subtype":"init","session_id":"s-1","tools":["Read","Grep"],"permissionMode":"dontAsk","cwd":"/x"}"#
            ),
            Line::Init {
                session_id: Some("s-1".into()),
                tools: Some(vec!["Read".into(), "Grep".into()]),
                permission_mode: Some("dontAsk".into()),
            }
        );
        // What it leaves out is said to be missing, not empty.
        assert_eq!(
            one(r#"{"type":"system","subtype":"init","available_tools":["Bash"]}"#),
            Line::Init {
                session_id: None,
                tools: None,
                permission_mode: None,
            }
        );
        // A tool that isn't a name is kept as something revu won't allow.
        let Line::Init { tools, .. } =
            one(r#"{"type":"system","subtype":"init","session_id":"s","tools":[7]}"#)
        else {
            panic!()
        };
        assert_eq!(tools.unwrap(), ["(not a name)"]);
    }

    #[test]
    fn a_message_gives_its_text_and_tool_uses_in_order() {
        let line = format!(
            r#"{{"type":"assistant","message":{{"content":[
                {{"type":"text","text":"Reading."}},
                {{"type":"tool_use","name":"Read","input":{{"file_path":"{DIR}/diff/0001.diff"}}}},
                {{"type":"tool_use","name":"Grep","input":{{"pattern":"unsafe","path":"{DIR}"}}}},
                {{"type":"tool_use","name":"Glob","input":{{"pattern":"**/*.rs"}}}},
                {{"type":"thinking","thinking":""}},
                {{"type":"text","text":"  "}}
            ]}}}}"#
        );
        assert_eq!(
            parse(&line, Path::new(DIR)),
            [
                Line::Text("Reading.".into()),
                Line::ToolUse {
                    tool: "Read".into(),
                    detail: "diff/0001.diff".into()
                },
                Line::ToolUse {
                    tool: "Grep".into(),
                    detail: "unsafe in .".into()
                },
                Line::ToolUse {
                    tool: "Glob".into(),
                    detail: "**/*.rs".into()
                },
            ]
        );
    }

    #[test]
    fn a_path_outside_stays_whole_and_details_are_bounded() {
        let Line::ToolUse { detail, .. } = one(
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Read","input":{"file_path":"/home/me/.ssh/id_rsa"}}]}}"#,
        ) else {
            panic!()
        };
        assert_eq!(detail, "/home/me/.ssh/id_rsa");
        let long = "x".repeat(500);
        let Line::ToolUse { detail, .. } = one(&format!(
            r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","name":"Glob","input":{{"pattern":"{long}"}}}}]}}}}"#
        )) else {
            panic!()
        };
        assert_eq!(detail.chars().count(), MAX_DETAIL_CHARS + 1);
    }

    #[test]
    fn the_end_says_how_it_went() {
        assert_eq!(
            one(
                r#"{"type":"result","subtype":"success","is_error":false,"num_turns":3,"total_cost_usd":0.12,"result":"Done."}"#
            ),
            Line::Result {
                subtype: "success".into(),
                is_error: false,
                turns: Some(3),
                cost_usd: Some(0.12),
                message: Some("Done.".into()),
            }
        );
    }

    #[test]
    fn anything_else_says_nothing() {
        for line in [
            "",
            "not json",
            "[1]",
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"secret"}]}}"#,
            r#"{"type":"system","subtype":"compact_boundary"}"#,
        ] {
            assert_eq!(parse(line, Path::new(DIR)), [], "{line}");
        }
    }
}
