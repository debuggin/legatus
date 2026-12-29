//! The agent the tests speak to: it speaks ACP, does what its words say, and writes down in its folder whether a conversation's turn is open, as a
//! real one does in its own store.
//!
//! `work` starts a script with a child and keeps the turn open until it is told `enough`; `hang` keeps it open whatever comes; `die` ends the agent;
//! `fail` answers with an error; `ask` asks for permission; `recall` tells all that was said to it before; `options` tells how they are set;
//! anything else is said back.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use agent_client_protocol::v1::schema::{
    AgentCapabilities, CancelNotification, CloseSessionRequest, CloseSessionResponse, ContentBlock, ContentChunk, InitializeRequest,
    InitializeResponse, NewSessionRequest, NewSessionResponse, PermissionOption, PermissionOptionKind, PromptRequest, PromptResponse,
    RequestPermissionOutcome, RequestPermissionRequest, ResumeSessionRequest, ResumeSessionResponse, SessionCapabilities,
    SessionCloseCapabilities, SessionConfigOption, SessionConfigOptionValue, SessionConfigSelectOption, SessionId, SessionNotification,
    SessionResumeCapabilities, SessionUpdate, SetSessionConfigOptionRequest, SetSessionConfigOptionResponse, StopReason, ToolCallUpdate,
    ToolCallUpdateFields,
};
use agent_client_protocol::v1::{ConnectionTo, Responder};
use agent_client_protocol::{Agent, Client, Error, Result, Stdio as Standard, on_receive_notification, on_receive_request};

/// The turn that is open, with whether it can be cancelled.
type Turn = Arc<Mutex<Option<(Responder<PromptResponse>, bool)>>>;

fn main() -> Result<()> {
    let arguments: Vec<String> = std::env::args().collect();
    match arguments.get(1).map(String::as_str) {
        Some("script") => run_script(Path::new(&arguments[2]), true),
        Some("child") => run_script(Path::new(&arguments[2]), false),
        kind => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(Error::into_internal_error)?
            .block_on(speak(kind == Some("bare"))),
    }
}

/// Lives until it is ended, and as long as it lives nobody else can open its file.
fn run_script(file: &Path, with_child: bool) -> Result<()> {
    let held = OpenOptions::new().create(true).write(true).truncate(false).share_mode(0).open(file).map_err(Error::into_internal_error)?;
    if with_child {
        start("child", &file.with_extension("child")).map_err(Error::into_internal_error)?;
    }
    loop {
        std::thread::park();
        let _: &File = &held;
    }
}

fn start(what: &str, file: &Path) -> io::Result<()> {
    Command::new(std::env::current_exe()?).arg(what).arg(file).stdin(Stdio::null()).stdout(Stdio::null()).spawn().map(drop)
}

fn file(session: &SessionId, ending: &str) -> PathBuf {
    PathBuf::from(format!("{session}.{ending}"))
}

fn turn_is(session: &SessionId, what: &str) -> Result<()> {
    fs::write(file(session, "turn"), what).map_err(Error::into_internal_error)
}

fn say(client: &ConnectionTo<Client>, session: &SessionId, words: &str) -> Result<()> {
    let piece = ContentChunk::new(ContentBlock::from(words));
    client.send_notification(SessionNotification::new(session.clone(), SessionUpdate::AgentMessageChunk(piece)))
}

fn end(session: &SessionId, turn: Responder<PromptResponse>, why: StopReason) -> Result<()> {
    turn_is(session, "over")?;
    turn.respond(PromptResponse::new(why))
}

/// A model and a switch. Another model turns the switch off, as real agents change one option with another.
#[derive(Clone)]
struct Options {
    model: String,
    fast: bool,
}

impl Options {
    fn all(&self) -> Vec<SessionConfigOption> {
        let models = ["small", "large"].map(|model| SessionConfigSelectOption::new(model, model)).to_vec();
        vec![
            SessionConfigOption::select("model", "Model", self.model.clone(), models),
            SessionConfigOption::boolean("fast", "Fast", self.fast),
        ]
    }
}

async fn speak(bare: bool) -> Result<()> {
    let turn: Turn = Arc::default();
    let (prompted, cancelled) = (turn.clone(), turn);
    let closed = Arc::new(Mutex::new(None));
    let closing = closed.clone();
    let options = Arc::new(Mutex::new(Options { model: "small".into(), fast: false }));
    let (made, resumed, set, told) = (options.clone(), options.clone(), options.clone(), options);
    Agent
        .v1()
        .on_receive_request(
            async move |asked: InitializeRequest, responder, _| {
                let mut able = SessionCapabilities::new();
                if !bare {
                    able = able.resume(SessionResumeCapabilities::new()).close(SessionCloseCapabilities::new());
                }
                responder.respond(
                    InitializeResponse::new(asked.protocol_version).agent_capabilities(AgentCapabilities::new().session_capabilities(able)),
                )
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |_: NewSessionRequest, responder, _| {
                let session = SessionId::new(format!("session-{}", std::process::id()));
                turn_is(&session, "none")?;
                responder.respond(NewSessionResponse::new(session).config_options(made.lock().expect("no panic").all()))
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |asked: ResumeSessionRequest, responder, _| {
                if file(&asked.session_id, "turn").exists() {
                    responder.respond(ResumeSessionResponse::new().config_options(resumed.lock().expect("no panic").all()))
                } else {
                    responder.respond_with_error(Error::invalid_params().data(format!("no session {}", asked.session_id)))
                }
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |asked: SetSessionConfigOptionRequest, responder, _| {
                let mut options = set.lock().expect("no panic");
                match (asked.config_id.to_string().as_str(), &asked.value) {
                    ("model", SessionConfigOptionValue::ValueId { value }) if ["small", "large"].contains(&value.to_string().as_str()) => {
                        *options = Options { model: value.to_string(), fast: false };
                    }
                    ("fast", SessionConfigOptionValue::Boolean { value }) => options.fast = *value,
                    _ => return responder.respond_with_error(Error::invalid_params()),
                }
                responder.respond(SetSessionConfigOptionResponse::new(options.all()))
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |asked: PromptRequest, responder, client| {
                let options = told.lock().expect("no panic").clone();
                prompt(&asked, responder, &client, &prompted, &options)
            },
            on_receive_request!(),
        )
        .on_receive_notification(
            async move |told: CancelNotification, _| {
                // The script is left alone: whoever stops the agent has to end what it started.
                let open = cancelled.lock().expect("no panic").take_if(|(_, can_end)| *can_end);
                match open {
                    Some((turn, _)) => end(&told.session_id, turn, StopReason::Cancelled),
                    None => turn_is(&told.session_id, "over"),
                }
            },
            on_receive_notification!(),
        )
        .on_receive_request(
            async move |asked: CloseSessionRequest, responder, _| {
                *closing.lock().expect("no panic") = Some(asked.session_id);
                responder.respond(CloseSessionResponse::new())
            },
            on_receive_request!(),
        )
        .connect_to(Standard::new())
        .await?;
    // Its input is closed. Like a real agent it answers first and writes down afterwards.
    std::thread::sleep(std::time::Duration::from_millis(100));
    let Some(session) = closed.lock().expect("no panic").take() else { return Ok(()) };
    let was = fs::read_to_string(file(&session, "turn")).unwrap_or_default();
    turn_is(&session, &format!("{was}, closed"))
}

fn prompt(
    asked: &PromptRequest,
    responder: Responder<PromptResponse>,
    client: &ConnectionTo<Client>,
    turn: &Turn,
    options: &Options,
) -> Result<()> {
    let session = &asked.session_id;
    let words = match &asked.prompt[..] {
        [ContentBlock::Text(text)] => text.text.as_str(),
        _ => return responder.respond_with_error(Error::invalid_params()),
    };
    let mut before = OpenOptions::new().create(true).append(true).open(file(session, "said")).map_err(Error::into_internal_error)?;
    writeln!(before, "{words}").map_err(Error::into_internal_error)?;
    turn_is(session, "open")?;
    let mut open = turn.lock().expect("no panic");
    let steered = open.take();
    let steers = steered.is_some();
    if let Some((earlier, _)) = steered {
        earlier.respond(PromptResponse::new(StopReason::EndTurn))?;
    }
    match words {
        "work" | "hang" => {
            say(client, session, "working")?;
            start("script", &file(session, "script")).map_err(Error::into_internal_error)?;
            *open = Some((responder, words == "work"));
            Ok(())
        }
        "die" => std::process::exit(7),
        "fail" => responder.respond_with_error(Error::internal_error().data("as it was told")),
        "ask" => {
            let (client, session) = (client.clone(), session.clone());
            let options = [("yes", PermissionOptionKind::AllowOnce), ("no", PermissionOptionKind::RejectOnce)];
            let call = ToolCallUpdate::new("1", ToolCallUpdateFields::new().title("format the disk"));
            let options = options.map(|(name, kind)| PermissionOption::new(name, name, kind)).to_vec();
            let asks = client.clone();
            asks.spawn(async move {
                let answer = client.send_request(RequestPermissionRequest::new(session.clone(), call, options)).block_task().await?;
                let answer = match answer.outcome {
                    RequestPermissionOutcome::Selected(chosen) => chosen.option_id.to_string(),
                    _ => "nothing".into(),
                };
                say(&client, &session, &format!("it said {answer}"))?;
                end(&session, responder, StopReason::EndTurn)
            })
        }
        "options" => {
            say(client, session, &format!("{} {}", options.model, options.fast))?;
            end(session, responder, StopReason::EndTurn)
        }
        "recall" => {
            let before = fs::read_to_string(file(session, "said")).map_err(Error::into_internal_error)?;
            say(client, session, &before.lines().collect::<Vec<_>>().join(", "))?;
            end(session, responder, StopReason::EndTurn)
        }
        _ => {
            say(client, session, &format!("heard {words}"))?;
            if steers && words != "enough" {
                *open = Some((responder, true));
                return Ok(());
            }
            end(session, responder, StopReason::EndTurn)
        }
    }
}
