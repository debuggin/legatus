//! The agent the tests speak to: it speaks ACP, does what its words say, and writes down in its folder whether a conversation's turn is open, as a
//! real one does in its own store.
//!
//! Words: `work` starts a script with a child and keeps the turn open until it is told `enough`; `leave` does the same with a script that is not in
//! the agent's job, as with a program from the Microsoft Store, and whose parent is gone; `hang` keeps the turn open whatever comes; `die` ends the
//! agent, and `crash` does that after it has started the script; `fail` answers with an error; `ask` asks for permission; `recall` tells all that was said to it before; `options` tells how they are set;
//! `environment` tells the variables TEST_WORD and TEST_KEY; `nest` does as `work` and
//! starts an agent of its own with legatus, on the task `inner`; `huge` says 20 MB in one line; `flood` and a number sends so many updates; `when` tells the time in microseconds; `quiet` says nothing; `linger` keeps
//! the agent from ending as long as the file `linger` is there; anything else is said back.
//!
//! Its argument makes it another agent: `bare` can neither take up nor close a conversation, `loads` takes one up by telling it again, `locked` is
//! not signed in, `silent` never answers, `noisy` prints lines that are no ACP, `other` prints one and ends, `quick` ends without a pause.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use agent_client_protocol::v1::schema::{
    AgentCapabilities, CancelNotification, CloseSessionRequest, CloseSessionResponse, ContentBlock, ContentChunk, InitializeRequest,
    InitializeResponse, LoadSessionRequest, LoadSessionResponse, MessageId, NewSessionRequest, NewSessionResponse, PermissionOption,
    PermissionOptionKind, PromptRequest, PromptResponse, RequestPermissionOutcome, RequestPermissionRequest, ResumeSessionRequest,
    ResumeSessionResponse, SessionCapabilities, SessionCloseCapabilities, SessionConfigOption, SessionConfigOptionValue,
    SessionConfigSelectOption, SessionId, SessionNotification, SessionResumeCapabilities, SessionUpdate, SetSessionConfigOptionRequest,
    SetSessionConfigOptionResponse, StopReason, ToolCallUpdate, ToolCallUpdateFields,
};
use agent_client_protocol::v1::{ConnectionTo, Responder};
use agent_client_protocol::{
    Agent, Client, Error, JsonRpcRequest, JsonRpcResponse, Result, Stdio as Standard, on_receive_notification, on_receive_request,
};
use serde::{Deserialize, Serialize};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateProcessW, EXTENDED_STARTUPINFO_PRESENT, InitializeProcThreadAttributeList, OpenProcess,
    PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, PROCESS_CREATE_PROCESS, PROCESS_INFORMATION, STARTUPINFOEXW, UpdateProcThreadAttribute,
};

/// The turn that is open, with whether it can be cancelled.
type Turn = Arc<Mutex<Option<(Responder<PromptResponse>, bool)>>>;

#[derive(Debug, Clone, Serialize, Deserialize, JsonRpcRequest)]
#[request(method = "_session/steering", response = Reply)]
struct Steer {
    #[serde(flatten)]
    request: PromptRequest,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonRpcResponse)]
struct Reply {
    outcome: String,
}

fn main() -> Result<()> {
    let arguments: Vec<String> = std::env::args().collect();
    match arguments.get(1).map(String::as_str) {
        Some("launch") => {
            // The test assigns this launcher to a job before it sends the command.
            let mut line = String::new();
            io::stdin().read_line(&mut line).unwrap();
            let args: Vec<String> = serde_json::from_str(&line).unwrap();
            let status = Command::new(&arguments[2]).args(args).stdin(Stdio::null()).status().unwrap();
            assert!(status.success());
            Ok(())
        }
        Some("script") => run_script(Path::new(&arguments[2]), true),
        Some("child") => run_script(Path::new(&arguments[2]), false),
        Some("leaves") => start("script", Path::new(&arguments[2])).map_err(Error::into_internal_error),
        Some("silent") => loop {
            std::thread::park();
        },
        Some("other") => {
            println!("this is no ACP");
            Ok(())
        }
        kind => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(Error::into_internal_error)?
            .block_on(speak(kind.unwrap_or_default().to_owned())),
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

/// Starts a program that is not in this one's job but in that of the process whose number stands in TEST_OUTSIDE.
fn start_outside(what: &str, file: &Path) -> io::Result<()> {
    let wide = |text: &Path| -> Vec<u16> { text.as_os_str().encode_wide().chain([0]).collect() };
    let outside = std::env::var("TEST_OUTSIDE").ok().and_then(|id| id.parse().ok()).ok_or(io::ErrorKind::NotFound)?;
    let program = std::env::current_exe()?;
    let file = std::path::absolute(file)?;
    let mut line = wide(Path::new(&format!("\"{}\" {what} \"{}\"", program.display(), file.display())));
    let done = unsafe {
        let parent = OpenProcess(PROCESS_CREATE_PROCESS, 0, outside);
        let mut size = 0;
        InitializeProcThreadAttributeList(null_mut(), 1, 0, &raw mut size);
        let mut attributes = vec![0usize; size.div_ceil(size_of::<usize>())];
        let list = attributes.as_mut_ptr().cast();
        InitializeProcThreadAttributeList(list, 1, 0, &raw mut size);
        let kind = PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize;
        UpdateProcThreadAttribute(list, 0, kind, (&raw const parent).cast(), size_of_val(&parent), null_mut(), null());
        let mut how = STARTUPINFOEXW { lpAttributeList: list, ..Default::default() };
        how.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        let mut made = PROCESS_INFORMATION::default();
        let flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW;
        CreateProcessW(null(), line.as_mut_ptr(), null(), null(), 0, flags, null(), null(), &raw const how.StartupInfo, &raw mut made)
    };
    if done == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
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
        let models = [("small", "Small One"), ("large", "Large One")].map(|(model, name)| SessionConfigSelectOption::new(model, name));
        vec![
            SessionConfigOption::select("model", "Model", self.model.clone(), models.to_vec()),
            SessionConfigOption::boolean("fast", "Fast", self.fast),
            SessionConfigOption::select("thought_level", "Thinking", "high", vec![SessionConfigSelectOption::new("high", "High")]),
        ]
    }
}

async fn speak(kind: String) -> Result<()> {
    let turn: Turn = Arc::default();
    let (prompted, steering, cancelled) = (turn.clone(), turn.clone(), turn);
    let closed = Arc::new(Mutex::new(None));
    let closing = closed.clone();
    let options = Arc::new(Mutex::new(Options { model: "small".into(), fast: false }));
    let (made, resumed, set, told) = (options.clone(), options.clone(), options.clone(), options);
    let (locked, noisy, quick) = (kind == "locked", kind == "noisy", kind == "quick");
    Agent
        .v1()
        .on_receive_request(
            async move |asked: InitializeRequest, responder, _| {
                let mut able = SessionCapabilities::new();
                if kind != "bare" && kind != "loads" {
                    able = able.resume(SessionResumeCapabilities::new()).close(SessionCloseCapabilities::new());
                }
                let able = AgentCapabilities::new().session_capabilities(able).load_session(kind == "loads");
                let mut response = InitializeResponse::new(asked.protocol_version).agent_capabilities(able);
                if kind == "steer" {
                    response.meta = Some([("steering".into(), serde_json::json!({"supported":true}))].into_iter().collect());
                }
                responder.respond(response)
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |_: NewSessionRequest, responder, _| {
                if locked {
                    return responder.respond_with_error(Error::auth_required());
                }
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
            async move |asked: LoadSessionRequest, responder, client| {
                say(&client, &asked.session_id, "what I said before")?;
                responder.respond(LoadSessionResponse::new())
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
                    ("thought_level", SessionConfigOptionValue::ValueId { value }) if value.to_string() == "high" => {}
                    _ => return responder.respond_with_error(Error::invalid_params()),
                }
                responder.respond(SetSessionConfigOptionResponse::new(options.all()))
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |asked: PromptRequest, responder, client| {
                let options = told.lock().expect("no panic").clone();
                if noisy {
                    println!("this is no ACP\n\n{{\"nor\": \"this\"}}\n[1, 2]");
                }
                prompt(&asked, responder, &client, &prompted, &options)
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |Steer { request }: Steer, responder, client| {
                let [ContentBlock::Text(text)] = &request.prompt[..] else { return responder.respond_with_error(Error::invalid_params()) };
                assert_eq!(request.meta.unwrap()["steering"]["idleBehavior"], "promptRequired");
                let mut open = steering.lock().unwrap();
                let outcome = match text.text.as_str() {
                    "reject" => "failed",
                    "error" => return responder.respond_with_error(Error::invalid_params()),
                    "idle" => {
                        end(&request.session_id, open.take().unwrap().0, StopReason::EndTurn)?;
                        "promptRequired"
                    }
                    "enough" => {
                        say(&client, &request.session_id, "steered")?;
                        end(&request.session_id, open.take().unwrap().0, StopReason::EndTurn)?;
                        "injected"
                    }
                    _ => "injected",
                };
                responder.respond(Reply { outcome: outcome.into() })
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
    if !quick {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    while Path::new("linger").exists() {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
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
    if let Some(count) = words.strip_prefix("flood ").and_then(|count| count.parse::<u64>().ok()) {
        // Straight to the output, which makes it wait for the reader. A thousand pieces make one message.
        for number in 0..count {
            let piece = ContentChunk::new(ContentBlock::from("word ")).message_id(MessageId::new((number / 1000).to_string()));
            let update = SessionNotification::new(session.clone(), SessionUpdate::AgentMessageChunk(piece));
            println!("{}", serde_json::json!({"jsonrpc": "2.0", "method": "session/update", "params": update}));
        }
        return end(session, responder, StopReason::EndTurn);
    }
    match words {
        "work" | "hang" | "leave" | "nest" | "crash" => {
            say(client, session, "working")?;
            let script = file(session, "script");
            let started = if words == "leave" { start_outside("leaves", &script) } else { start("script", &script) };
            started.map_err(Error::into_internal_error)?;
            if words == "crash" {
                while !file(session, "child").exists() {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                std::process::exit(7);
            }
            if words == "nest" {
                let legatus = Command::new(std::env::var("TEST_LEGATUS").map_err(Error::into_internal_error)?)
                    .args(["start", "inner", "work", "--"])
                    .arg(std::env::current_exe().map_err(Error::into_internal_error)?)
                    .output();
                if !legatus.map_err(Error::into_internal_error)?.status.success() {
                    return responder.respond_with_error(Error::internal_error());
                }
            }
            *open = Some((responder, words != "hang"));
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
        "environment" => {
            let told = ["TEST_WORD", "TEST_KEY"].map(|name| std::env::var(name).unwrap_or_default());
            say(client, session, &told.join(", "))?;
            end(session, responder, StopReason::EndTurn)
        }
        "huge" => {
            say(client, session, &"x".repeat(20_000_000))?;
            end(session, responder, StopReason::EndTurn)
        }
        "when" => {
            let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_err(Error::into_internal_error)?;
            say(client, session, &now.as_micros().to_string())?;
            end(session, responder, StopReason::EndTurn)
        }
        "quiet" | "linger" => end(session, responder, StopReason::EndTurn),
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
