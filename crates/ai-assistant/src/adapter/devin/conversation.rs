//! One turn's conversation with `devin acp`: what revu says, and what each
//! line it hears means. No process here, so every rule that depends on what
//! `devin` says is in one place, and tested line by line.
//!
//! Everything in a line may echo the pull request, so none of it is
//! trusted: texts are cleaned where they are drawn, and what revu acts on
//! (the session id, the mode, the tools, the paths) is checked.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::command::MODE;
use crate::adapter::process::Stop;
use crate::adapter::project_files::PROJECT_DIR;
use crate::domain::{AgentEvent, AgentTurn, SessionId};

/// The version of the Agent Client Protocol spoken.
const PROTOCOL: u64 = 1;

/// The protocol's error for an agent that can't sign in.
const SIGNED_OUT: i64 = -32000;

/// The longest message kept, in bytes: far above what a model writes in one.
const MAX_TEXT_BYTES: usize = 1024 * 1024;

/// The longest tag of Devin's looked for in its text, in bytes.
const MAX_TAG_BYTES: usize = 1_000;

/// revu's requests, in the order it makes them; each one's id is its place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asked {
    Initialize,
    Open,
    SetMode,
    Prompt,
}

/// What to do about a line, in order.
#[derive(Debug, PartialEq)]
pub enum Step {
    /// Send `devin` this line.
    Send(String),
    /// Tell the reviewer.
    Tell(AgentEvent),
    /// The turn is over.
    Stop(Stop),
}

pub struct Conversation {
    message: String,
    resume: Option<SessionId>,
    /// The working directory, with links resolved.
    work: PathBuf,
    /// The request whose reply comes next.
    awaiting: Asked,
    session: Option<SessionId>,
    /// The mode `devin` last said it is in.
    mode: Option<String>,
    /// The message being written, until the agent does something else.
    text: String,
}

impl Conversation {
    /// `turn`, for a `devin` running in `work`.
    pub fn new(turn: &AgentTurn, work: PathBuf) -> Self {
        // `devin` takes no system prompt this way, so revu's instructions
        // open the session's first message; a follow-up has them already.
        let message = match turn.resume {
            None => format!("{}\n\n{}", turn.prompt.system, turn.prompt.user),
            Some(_) => turn.prompt.user.clone(),
        };
        Self {
            message,
            resume: turn.resume.clone(),
            work,
            awaiting: Asked::Initialize,
            session: None,
            mode: None,
            text: String::new(),
        }
    }

    /// The first line, or why the turn can't start.
    pub fn open(&self) -> Result<String, String> {
        // A message that starts with `/` is a command to `devin`, and
        // `/bypass` lifts every limit. revu's start with its own words.
        if self.message.trim_start().starts_with('/') {
            return Err("revu doesn't send devin a message that starts with /.".into());
        }
        Ok(request(
            Asked::Initialize,
            "initialize",
            json!({
                "protocolVersion": PROTOCOL,
                "clientCapabilities": {
                    "fs": { "readTextFile": false, "writeTextFile": false },
                    "terminal": false,
                },
                "clientInfo": { "name": "revu", "version": env!("CARGO_PKG_VERSION") },
            }),
        ))
    }

    /// What a line from `devin` means. One that isn't JSON, or says nothing
    /// revu uses, gives nothing.
    pub fn hear(&mut self, line: &[u8]) -> Vec<Step> {
        let mut steps = Vec::new();
        if let Ok(said) = serde_json::from_slice::<Value>(line)
            && let Err(stop) = self.take(&said, &mut steps)
        {
            // What it had written by then is still worth reading.
            steps.extend(self.written());
            steps.push(Step::Stop(stop));
        }
        steps
    }

    /// The message written so far, as the reviewer is told it.
    pub fn written(&mut self) -> Option<Step> {
        let text = cited(&std::mem::take(&mut self.text), &self.work);
        (!text.trim().is_empty()).then_some(Step::Tell(AgentEvent::Text(text)))
    }

    fn take(&mut self, said: &Value, steps: &mut Vec<Step>) -> Result<(), Stop> {
        match (said["method"].as_str(), said.get("id")) {
            // Whatever it asks for, revu doesn't do.
            (Some(_), Some(id)) => {
                let error = json!({ "code": -32601, "message": "revu doesn't do that" });
                steps.push(Step::Send(
                    json!({ "jsonrpc": "2.0", "id": id, "error": error }).to_string(),
                ));
                Ok(())
            }
            (Some("session/update"), None) => {
                let params = &said["params"];
                let ours = |id: &SessionId| params["sessionId"] == json!(id.as_str());
                if !self.session.as_ref().is_none_or(ours) {
                    return Err(stopped("it works in a session revu didn't open."));
                }
                self.update(&params["update"])
            }
            (None, Some(id)) if *id == json!(self.awaiting as u8) => self.reply(said, steps),
            _ => Ok(()),
        }
    }

    /// The reply to the request revu made last, and the next one.
    fn reply(&mut self, said: &Value, steps: &mut Vec<Step>) -> Result<(), Stop> {
        if let Some(error) = said.get("error") {
            return Err(refused(error));
        }
        let result = &said["result"];
        let (next, method, params) = match self.awaiting {
            Asked::Initialize => {
                if result["protocolVersion"] != json!(PROTOCOL) {
                    return Err(stopped(
                        "it speaks a version of its protocol revu doesn't know.",
                    ));
                }
                // Lossy: a folder without a name in Unicode is one `devin`
                // won't find, not one revu crashes on.
                let work = self.work.to_string_lossy();
                let mut params = json!({ "cwd": work, "mcpServers": [] });
                match &self.resume {
                    None => (Asked::Open, "session/new", params),
                    Some(id) => {
                        params["sessionId"] = json!(id.as_str());
                        (Asked::Open, "session/load", params)
                    }
                }
            }
            Asked::Open => {
                let id = match &self.resume {
                    Some(id) => id.clone(),
                    None => result["sessionId"]
                        .as_str()
                        .and_then(|id| SessionId::parse(id).ok())
                        .ok_or_else(|| stopped("it reported a session id revu can't use."))?,
                };
                let params = json!({ "sessionId": id.as_str(), "modeId": MODE });
                self.session = Some(id);
                // What it says next is what counts: see below.
                self.mode = None;
                (Asked::SetMode, "session/set_mode", params)
            }
            Asked::SetMode => {
                // `devin` says "done" to a mode it doesn't have, and goes to
                // the one that edits: only the mode it reports counts.
                if self.mode.as_deref() != Some(MODE) {
                    return Err(stopped("it didn't start in its read-only mode."));
                }
                let id = self.session.clone().expect("opened before its mode is set");
                let params = json!({
                    "sessionId": id.as_str(),
                    "prompt": [{ "type": "text", "text": self.message }],
                });
                steps.push(Step::Tell(AgentEvent::Started(id)));
                (Asked::Prompt, "session/prompt", params)
            }
            Asked::Prompt => {
                return Err(Stop::Finished(match result["stopReason"].as_str() {
                    Some("end_turn") => AgentEvent::Finished {
                        turns: None,
                        total: None,
                    },
                    Some("max_tokens") => {
                        AgentEvent::Failed("It stopped: its answer got too long.".into())
                    }
                    Some("refusal") => AgentEvent::Failed("It refused to answer.".into()),
                    other => AgentEvent::Failed(format!("It stopped early ({}).", why(other))),
                }));
            }
        };
        self.awaiting = next;
        steps.push(Step::Send(request(next, method, params)));
        Ok(())
    }

    /// Something that happened in the session.
    fn update(&mut self, update: &Value) -> Result<(), Stop> {
        let working = self.awaiting == Asked::Prompt;
        match update["sessionUpdate"].as_str().unwrap_or_default() {
            "current_mode_update" => {
                self.mode = update["currentModeId"].as_str().map(str::to_owned);
                if working && self.mode.as_deref() != Some(MODE) {
                    return Err(stopped("it left its read-only mode."));
                }
            }
            // Before the turn: a resumed conversation, played back.
            _ if !working => {}
            "agent_message_chunk" => {
                self.text
                    .push_str(update["content"]["text"].as_str().unwrap_or_default());
                if self.text.len() > MAX_TEXT_BYTES {
                    return Err(stopped("its message got too long."));
                }
            }
            "tool_call" | "tool_call_update" => {
                return Err(stopped("it tried a tool, and revu allows none yet."));
            }
            _ => {}
        }
        Ok(())
    }
}

fn request(asked: Asked, method: &str, params: Value) -> String {
    json!({ "jsonrpc": "2.0", "id": asked as u8, "method": method, "params": params }).to_string()
}

fn stopped(why: &str) -> Stop {
    Stop::failed(format!("revu stopped it: {why}"))
}

/// The reason `devin` gives, if any, no longer than a reviewer would read.
fn why(said: Option<&str>) -> String {
    let said = said.unwrap_or("it didn't say why");
    said.chars().take(500).collect()
}

/// Why `devin` refused a request.
fn refused(error: &Value) -> Stop {
    let said = why(error["message"].as_str());
    Stop::failed(if error["code"] == json!(SIGNED_OUT) {
        format!(
            "devin couldn't sign in. Run `devin auth login` if you aren't signed in, then try \
             again. It said: {said}"
        )
    } else {
        format!("It failed: {said}")
    })
}

/// `text` with Devin's own tags for code turned into what revu asks for, and
/// what a finding can start a draft from: a place in a code span, with the
/// path the pull request gives the file. `<ref_snippet
/// file="/…/project/src/a.rs" lines="3-5" />` is `src/a.rs:3-5`.
fn cited(text: &str, work: &Path) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    // Whether `out` ends inside a code span of the agent's own.
    let mut in_code = false;
    while let Some(at) = rest.find("<ref_") {
        out.push_str(&rest[..at]);
        for c in rest[..at].chars() {
            in_code = (c == '`') != in_code && c != '\n';
        }
        rest = &rest[at..];
        // Not far ahead, or many tags left open would take ever longer.
        let mut ahead = rest.len().min(MAX_TAG_BYTES);
        while !rest.is_char_boundary(ahead) {
            ahead -= 1;
        }
        let Some((place, end)) = rest[..ahead]
            .find("/>")
            .and_then(|end| Some((place(&rest[..end], work)?, end)))
        else {
            out.push_str("<ref_");
            rest = &rest["<ref_".len()..];
            continue;
        };
        rest = &rest[end + "/>".len()..];
        if in_code {
            out.push_str(&place);
            continue;
        }
        // Two code spans side by side would be one.
        let apart = |side: bool| if side { " " } else { "" };
        let (before, after) = (out.ends_with('`'), rest.starts_with('`'));
        out.extend([apart(before), "`", &place, "`", apart(after)]);
    }
    out + rest
}

/// The place a tag names: `path`, or `path:lines`. Nothing if it isn't one
/// whole tag of Devin's: what's around a tag left open is the agent's text.
fn place(tag: &str, work: &Path) -> Option<String> {
    let known = ["<ref_file ", "<ref_snippet "];
    let inside = known.iter().find_map(|name| tag.strip_prefix(name))?;
    if inside.contains(['<', '>', '\n']) {
        return None;
    }
    let file = Path::new(attribute(tag, "file")?);
    let file = match file.strip_prefix(work) {
        Ok(inside) => inside.strip_prefix(PROJECT_DIR).unwrap_or(inside),
        Err(_) => file,
    };
    let mut place = file.to_string_lossy().into_owned();
    if let Some(lines) = attribute(tag, "lines") {
        place.extend([":", lines]);
    }
    (!place.contains('`')).then_some(place)
}

/// The value of `name="…"` in a tag.
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let (_, after) = tag.split_once(&format!(" {name}=\""))?;
    after.split_once('"').map(|(value, _)| value)
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::domain::{Prompt, findings};

    /// A conversation in a folder of its own.
    struct Talk {
        conversation: Conversation,
        _dir: TempDir,
    }

    fn turn(user: &str, resume: Option<&str>) -> AgentTurn {
        AgentTurn {
            prompt: Prompt {
                system: "SYSTEM".into(),
                user: user.into(),
                files: None,
            },
            resume: resume.map(|id| SessionId::parse(id).unwrap()),
            project: None,
        }
    }

    /// Something that happened in the session [`Talk`] is in.
    fn update(kind: &str, fields: Value) -> Value {
        let mut update = fields;
        update["sessionUpdate"] = json!(kind);
        json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "update": update } })
    }

    /// The same, in the session `id`.
    fn within(id: &str, mut update: Value) -> Value {
        update["params"]["sessionId"] = json!(id);
        update
    }

    fn mode(id: &str) -> Value {
        update("current_mode_update", json!({ "currentModeId": id }))
    }

    fn text(text: &str) -> Value {
        update(
            "agent_message_chunk",
            json!({ "content": { "type": "text", "text": text } }),
        )
    }

    fn reply(id: u8, result: Value) -> Value {
        json!({ "jsonrpc": "2.0", "id": id, "result": result })
    }

    impl Talk {
        fn new(turn: &AgentTurn) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let work = dir.path().canonicalize().unwrap();
            Self {
                conversation: Conversation::new(turn, work),
                _dir: dir,
            }
        }

        /// A new session, started.
        fn working() -> Self {
            let mut talk = Self::new(&turn("Q", None));
            talk.start();
            talk
        }

        fn hear(&mut self, mut said: Value) -> Vec<Step> {
            // In the turn's session, unless a test says another.
            if let (Some(id), Some(params)) = (&self.conversation.session, said.get_mut("params"))
                && params.get("sessionId").is_none()
            {
                params["sessionId"] = json!(id.as_str());
            }
            self.conversation.hear(said.to_string().as_bytes())
        }

        fn start(&mut self) -> Vec<Step> {
            self.hear(reply(0, json!({ "protocolVersion": 1 })));
            self.hear(reply(1, json!({ "sessionId": "quick-catmint" })));
            self.hear(mode("ask"));
            self.hear(reply(2, json!({})))
        }
    }

    fn sent(steps: &[Step]) -> Value {
        let line = steps.iter().find_map(|step| match step {
            Step::Send(line) => Some(line),
            _ => None,
        });
        serde_json::from_str(line.expect("a line to send")).unwrap()
    }

    /// Why the last step stops the turn.
    fn why(steps: &[Step]) -> &str {
        match steps.last() {
            Some(Step::Stop(Stop::Ended(AgentEvent::Failed(why)))) => why,
            other => panic!("not stopped by revu: {other:?}"),
        }
    }

    #[test]
    fn a_session_opens_in_its_read_only_mode_before_anything_is_asked() {
        let mut talk = Talk::new(&turn("Q", None));
        let hello: Value = serde_json::from_str(&talk.conversation.open().unwrap()).unwrap();
        assert_eq!(hello["method"], "initialize");
        assert_eq!(hello["params"]["clientCapabilities"]["terminal"], false);

        let open = sent(&talk.hear(reply(0, json!({ "protocolVersion": 1 }))));
        assert_eq!(open["method"], "session/new");
        assert_eq!(open["params"]["mcpServers"], json!([]));
        assert_eq!(
            open["params"]["cwd"],
            talk.conversation.work.display().to_string()
        );

        let steps = talk.hear(reply(1, json!({ "sessionId": "quick-catmint" })));
        let set = sent(&steps);
        assert_eq!(set["method"], "session/set_mode");
        assert_eq!(set["params"]["modeId"], "ask");
        assert_eq!(steps.len(), 1, "not started yet: {steps:?}");

        assert_eq!(talk.hear(mode("ask")), []);
        let steps = talk.hear(reply(2, json!({})));
        let id = SessionId::parse("quick-catmint").unwrap();
        assert_eq!(steps[0], Step::Tell(AgentEvent::Started(id)));
        let prompt = sent(&steps);
        assert_eq!(prompt["method"], "session/prompt");
        assert_eq!(prompt["params"]["sessionId"], "quick-catmint");
        assert_eq!(prompt["params"]["prompt"][0]["text"], "SYSTEM\n\nQ");
    }

    #[test]
    fn only_the_mode_it_reports_counts() {
        // `devin` answers "done" to a mode it doesn't have, then edits.
        for reported in [None, Some("accept-edits")] {
            let mut talk = Talk::new(&turn("Q", None));
            talk.hear(reply(0, json!({ "protocolVersion": 1 })));
            // What it said before the mode was set doesn't count either.
            talk.hear(mode("ask"));
            talk.hear(reply(1, json!({ "sessionId": "s" })));
            if let Some(reported) = reported {
                talk.hear(mode(reported));
            }
            let steps = talk.hear(reply(2, json!({})));
            assert!(why(&steps).contains("read-only mode"), "{steps:?}");
            assert_eq!(steps.len(), 1, "nothing started or sent: {steps:?}");
        }
        let mut talk = Talk::working();
        assert_eq!(talk.hear(mode("ask")), []);
        assert!(why(&talk.hear(mode("bypass"))).contains("left its read-only mode"));
    }

    #[test]
    fn a_start_revu_cant_use_stops_it() {
        let mut talk = Talk::new(&turn("Q", None));
        assert!(why(&talk.hear(reply(0, json!({ "protocolVersion": 2 })))).contains("version"));
        for id in [json!("--bypass"), json!(null)] {
            let mut talk = Talk::new(&turn("Q", None));
            talk.hear(reply(0, json!({ "protocolVersion": 1 })));
            assert!(why(&talk.hear(reply(1, json!({ "sessionId": id })))).contains("session id"));
        }
    }

    #[test]
    fn a_follow_up_loads_its_session_and_skips_what_it_plays_back() {
        let mut talk = Talk::new(&turn("Why?", Some("s-1")));
        let load = sent(&talk.hear(reply(0, json!({ "protocolVersion": 1 }))));
        assert_eq!(load["method"], "session/load");
        assert_eq!(load["params"]["sessionId"], "s-1");
        for old in [text("An old answer."), update("tool_call", json!({}))] {
            assert_eq!(talk.hear(old), []);
        }
        talk.hear(reply(1, json!({})));
        talk.hear(mode("ask"));
        let steps = talk.hear(reply(2, json!({})));
        // The instructions are in the session already.
        assert_eq!(sent(&steps)["params"]["prompt"][0]["text"], "Why?");

        assert_eq!(talk.hear(text("New.")), []);
        let steps = talk.hear(reply(3, json!({ "stopReason": "end_turn" })));
        assert_eq!(
            steps,
            [
                Step::Tell(AgentEvent::Text("New.".into())),
                Step::Stop(Stop::Finished(AgentEvent::Finished {
                    turns: None,
                    total: None,
                })),
            ]
        );
    }

    #[test]
    fn a_resumed_session_reports_its_mode_again() {
        // What `devin` 3000.18.13 said, offline, as it resumed a session left
        // in `ask`. Only the modes it lists are cut short.
        let mut talk = Talk::new(&turn("Why?", Some("volcano-frill")));
        let heard = [
            r#"{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1}}"#,
            r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"volcano-frill","update":{"sessionUpdate":"current_mode_update","currentModeId":"ask"}}}"#,
            r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"volcano-frill","update":{"sessionUpdate":"session_info_update","_meta":{"cognition.ai/eventType":"plugins_activated","cognition.ai/activatedPlugins":[]}}}}"#,
            r#"{"jsonrpc":"2.0","id":1,"result":{"modes":{"currentModeId":"ask","availableModes":[{"id":"ask","name":"Ask"}]}}}"#,
            r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"volcano-frill","update":{"sessionUpdate":"current_mode_update","currentModeId":"ask"}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"result":{}}"#,
        ];
        let steps: Vec<Step> = heard
            .iter()
            .flat_map(|line| talk.conversation.hear(line.as_bytes()))
            .collect();
        let sent: Vec<Value> = steps
            .iter()
            .filter_map(|step| match step {
                Step::Send(line) => serde_json::from_str(line).ok(),
                _ => None,
            })
            .collect();
        let methods: Vec<_> = sent.iter().map(|line| &line["method"]).collect();
        assert_eq!(
            methods,
            ["session/load", "session/set_mode", "session/prompt"]
        );
    }

    #[test]
    fn another_sessions_news_stops_it() {
        // Its `ask` isn't this session's.
        let mut talk = Talk::new(&turn("Q", None));
        talk.hear(reply(0, json!({ "protocolVersion": 1 })));
        talk.hear(reply(1, json!({ "sessionId": "quick-catmint" })));
        let steps = talk.hear(within("another", mode("ask")));
        assert!(why(&steps).contains("didn't open"), "{steps:?}");
        // Nor can an agent work where revu doesn't look.
        for news in [text("Hi."), update("tool_call", json!({}))] {
            let steps = Talk::working().hear(within("another", news));
            assert!(why(&steps).contains("didn't open"), "{steps:?}");
        }
    }

    #[test]
    fn a_message_devin_would_take_for_a_command_isnt_sent() {
        for (user, resume) in [("/bypass", Some("s-1")), ("  /ask x", Some("s-1"))] {
            let talk = Talk::new(&turn(user, resume));
            assert!(talk.conversation.open().is_err(), "{user}");
        }
        // Later in a message it's only text.
        assert!(
            Talk::new(&turn("Q\n/bypass", None))
                .conversation
                .open()
                .is_ok()
        );
    }

    #[test]
    fn a_tool_stops_it() {
        for kind in ["tool_call", "tool_call_update"] {
            let mut talk = Talk::working();
            talk.hear(text("Reading."));
            let steps = talk.hear(update(kind, json!({ "toolCallId": "c1" })));
            assert!(why(&steps).contains("allows none"), "{steps:?}");
            assert_eq!(steps.len(), 2, "what it wrote stays: {steps:?}");
        }
    }

    #[test]
    fn text_is_told_whole() {
        let mut talk = Talk::working();
        assert_eq!(talk.hear(text("Look")), []);
        assert_eq!(talk.hear(text("s fine.")), []);
        let told = talk.conversation.written();
        assert_eq!(
            told,
            Some(Step::Tell(AgentEvent::Text("Looks fine.".into())))
        );
        // Nothing but blanks is nothing.
        talk.hear(text(" \n"));
        assert_eq!(talk.conversation.written(), None);
    }

    #[test]
    fn a_message_without_end_stops_it() {
        let mut talk = Talk::working();
        let half = "x".repeat(MAX_TEXT_BYTES / 2);
        assert_eq!(talk.hear(text(&half)), []);
        assert_eq!(talk.hear(text(&half)), []);
        let steps = talk.hear(text("x"));
        assert!(why(&steps).contains("too long"), "{}", why(&steps));
        assert_eq!(steps.len(), 2, "what it wrote stays");
    }

    #[test]
    fn how_it_ended_is_said() {
        let refusal = |code: i64, message: &str| {
            let error = json!({ "code": code, "message": message });
            json!({ "jsonrpc": "2.0", "id": 3, "error": error })
        };
        let signed_out = Talk::working().hear(refusal(-32000, "Please log in to use Devin."));
        assert!(
            why(&signed_out).contains("Run `devin auth login`"),
            "{signed_out:?}"
        );
        let broken = Talk::working().hear(refusal(-32013, "An internal error occurred"));
        assert_eq!(why(&broken), "It failed: An internal error occurred");
        for (reason, said) in [
            (json!("refusal"), "It refused to answer."),
            (json!("max_tokens"), "It stopped: its answer got too long."),
            (
                json!("max_turn_requests"),
                "It stopped early (max_turn_requests).",
            ),
            (json!(null), "It stopped early (it didn't say why)."),
            (
                json!("x".repeat(600)),
                &format!("It stopped early ({}).", "x".repeat(500)),
            ),
        ] {
            let steps = Talk::working().hear(reply(3, json!({ "stopReason": reason })));
            assert_eq!(
                steps,
                [Step::Stop(Stop::Finished(AgentEvent::Failed(said.into())))]
            );
        }
    }

    #[test]
    fn what_revu_doesnt_know_is_answered_or_ignored() {
        let mut talk = Talk::working();
        let ask = json!({ "jsonrpc": "2.0", "id": 9, "method": "fs/read_text_file", "params": {} });
        let answer = sent(&talk.hear(ask));
        assert_eq!(
            (&answer["id"], &answer["error"]["code"]),
            (&json!(9), &json!(-32601))
        );
        for line in [
            "",
            "not json",
            "[1]",
            "{}",
            r#"{"jsonrpc":"2.0","method":"_cognition.ai/turn_stats","params":{}}"#,
            r#"{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1}}"#,
        ] {
            assert_eq!(talk.conversation.hear(line.as_bytes()), [], "{line}");
        }
    }

    #[test]
    fn devins_tags_for_code_become_places() {
        let work = Path::new("/w");
        for (said, shown) in [
            (
                r#"See <ref_snippet file="/w/project/src/a.rs" lines="3-5" />."#,
                "See `src/a.rs:3-5`.",
            ),
            (
                r#"<ref_file file="/w/diff/0001.diff" /><ref_file file="/x/b.rs"/>"#,
                "`diff/0001.diff` `/x/b.rs`",
            ),
            (r#"`x`<ref_file file="/w/a.rs" />`y`"#, "`x` `a.rs` `y`"),
            // The pull request's own `project`, in the copy and named as is.
            (
                r#"<ref_file file="/w/project/project/a.rs" /> <ref_file file="project/a.rs" />"#,
                "`project/a.rs` `project/a.rs`",
            ),
            // In a code span already, but not after one that never closes.
            (
                r#"`at <ref_file file="/w/a.rs" />`, <ref_file file="/w/b.rs" />"#,
                "`at a.rs`, `b.rs`",
            ),
            ("it`s\n<ref_file file=\"/w/a.rs\" />", "it`s\n`a.rs`"),
            // A tag left open takes nothing with it, and the next one counts.
            (
                r#"The <ref_file> tag is unsafe. See <ref_file file="/w/a.rs" />"#,
                "The <ref_file> tag is unsafe. See `a.rs`",
            ),
            (
                r#"<ref_file is a tag. See <ref_file file="/w/a.rs" />"#,
                "<ref_file is a tag. See `a.rs`",
            ),
            (
                r#"<ref_file > then file="/w/a.rs" />"#,
                r#"<ref_file > then file="/w/a.rs" />"#,
            ),
            (
                "<ref_file is\nnot file=\"/w/a.rs\" />",
                "<ref_file is\nnot file=\"/w/a.rs\" />",
            ),
            (
                r#"<ref_other file="/w/a.rs" />"#,
                r#"<ref_other file="/w/a.rs" />"#,
            ),
            // Not one: as it was.
            ("a <ref_file> b />", "a <ref_file> b />"),
            (
                r#"<ref_snippet lines="3" />"#,
                r#"<ref_snippet lines="3" />"#,
            ),
            (r#"<ref_file file="/w/a.rs""#, r#"<ref_file file="/w/a.rs""#),
            (
                r#"<ref_file file="/w/`a.rs" />"#,
                r#"<ref_file file="/w/`a.rs" />"#,
            ),
        ] {
            assert_eq!(cited(said, work), shown);
        }
        // So a finding that names its lines this way can start a draft.
        let said = "**Finding 1, LOW, certain: it overflows.**\n- **Where:** \
                    <ref_snippet file=\"/w/project/src/a.rs\" lines=\"3-5\" />";
        let found = findings(&cited(said, work));
        assert_eq!(found[0].places[0].to_string(), "src/a.rs:3-5");
        // Many left open don't take ever longer.
        let open = "<ref_".repeat(200_000);
        assert_eq!(cited(&open, work), open);
    }
}
