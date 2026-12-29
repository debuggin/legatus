//! The agent the tests speak to: it speaks ACP, does what its words say, and writes down in its folder whether a conversation's turn is open, as a
//! real one does in its own store.
//!
//! `work` starts a script with a child and keeps the turn open until it is told `enough`; `hang` keeps it open whatever comes; `die` ends the agent;
//! `fail` answers with an error; `ask` asks for permission; `recall` tells all that was said to it before; anything else is said back.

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
    SessionCloseCapabilities, SessionId, SessionNotification, SessionResumeCapabilities, SessionUpdate, StopReason, ToolCallUpdate,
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

async fn speak(bare: bool) -> Result<()> {
    let turn: Turn = Arc::default();
    let (prompted, cancelled) = (turn.clone(), turn);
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
            async |_: NewSessionRequest, responder, _| {
                let session = SessionId::new(format!("session-{}", std::process::id()));
                turn_is(&session, "none")?;
                responder.respond(NewSessionResponse::new(session))
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async |asked: ResumeSessionRequest, responder, _| {
                if file(&asked.session_id, "turn").exists() {
                    responder.respond(ResumeSessionResponse::new())
                } else {
                    responder.respond_with_error(Error::invalid_params().data(format!("no session {}", asked.session_id)))
                }
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |asked: PromptRequest, responder, client| prompt(&asked, responder, &client, &prompted),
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
            async |asked: CloseSessionRequest, responder, _| {
                let was = fs::read_to_string(file(&asked.session_id, "turn")).unwrap_or_default();
                turn_is(&asked.session_id, &format!("{was}, closed"))?;
                responder.respond(CloseSessionResponse::new())
            },
            on_receive_request!(),
        )
        .connect_to(Standard::new())
        .await
}

fn prompt(asked: &PromptRequest, responder: Responder<PromptResponse>, client: &ConnectionTo<Client>, turn: &Turn) -> Result<()> {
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
