//! The holder: one process for each agent that works. It starts the agent, speaks ACP with it over the agent's standard input and output, and
//! serves the pipe on which the short commands join. It ends with the agent's turn, and takes along all that the agent started.

use std::cell::RefCell;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::process::{ExitCode, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    CancelNotification, CloseSessionRequest, ContentBlock, ContentChunk, Implementation, InitializeRequest, LoadSessionRequest, MessageId,
    NewSessionRequest, PermissionOptionKind, PromptRequest, PromptResponse, RequestPermissionOutcome, RequestPermissionRequest,
    RequestPermissionResponse, ResumeSessionRequest, SelectedPermissionOutcome, SessionConfigId, SessionConfigKind, SessionConfigOption,
    SessionConfigOptionValue, SessionConfigValueId, SessionId, SessionNotification, SessionUpdate, SetSessionConfigOptionRequest,
};
use agent_client_protocol::{Agent, Client, Error, Lines, on_receive_notification, on_receive_request};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio::process::{ChildStdin, ChildStdout, Command};
use tokio::sync::{mpsc, oneshot};

use crate::record::{Place, Record};
use crate::{Result, system_windows as system};

/// What a holder is started with, one line of JSON on its standard input.
#[derive(Serialize, Deserialize)]
pub struct Order {
    pub task: String,
    pub agent: Vec<String>,
    pub folder: PathBuf,
    /// The conversation to take up again.
    pub session: Option<String>,
    /// Options of the conversation, such as the model, each with the value it is to have.
    pub options: Vec<(String, String)>,
    /// Without words the conversation is taken up only to end the turn that is still open in it.
    pub words: Option<String>,
}

/// What a holder answers to its order, one line on its standard output: the conversation, once the agent has the words, or why there is none.
pub type Report = Result<String>;

/// What a short command asks for, one line on the pipe. Only words get an answer, an empty line; the end of the holder answers the others.
#[derive(Serialize, Deserialize)]
pub enum Request {
    Say(String),
    /// Cancel the turn, and end when the agent has said that it is over.
    Stop,
    /// End without asking the agent.
    End,
}

/// What the holder waits for, in the order in which it came.
enum Event {
    Update(Box<SessionUpdate>),
    Refused(String),
    Answered(std::result::Result<PromptResponse, Error>),
    Say(String, oneshot::Sender<()>),
    Stop,
}

type Events = mpsc::UnboundedSender<Event>;

pub fn hold() -> ExitCode {
    let mut starter = Starter(true);
    // Letting go of the job ends this process too, so it is kept until everything is said.
    let job = system::Job::enter().map_err(|why| format!("no Windows job for the agent: {why}"));
    let done = take_order().and_then(|order| {
        let job = job.as_ref().map_err(Clone::clone)?;
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|why| why.to_string())?;
        runtime.block_on(run(order, job, &mut starter))
    });
    let Err(why) = done else { return ExitCode::SUCCESS };
    eprintln!("legatus: {why}");
    starter.report(Err(why));
    ExitCode::FAILURE
}

fn take_order() -> Result<Order> {
    let (input, output) = (io::stdin(), io::stdout());
    let kept = system::set_inherited(&input, false).and_then(|()| system::set_inherited(&output, false));
    let mut line = String::new();
    kept.and_then(|()| input.lock().read_line(&mut line)).map_err(|why| why.to_string())?;
    serde_json::from_str(&line).map_err(|why| format!("no order on standard input: {why}"))
}

/// Whoever started the holder and waits for its first word.
struct Starter(bool);

impl Starter {
    fn report(&mut self, report: Report) {
        if std::mem::take(&mut self.0) {
            // The starter may have been ended while it waited; the agent works all the same.
            let _ = writeln!(io::stdout(), "{}", serde_json::to_string(&report).expect("two texts are JSON"));
        }
    }
}

/// What one holder has in hand.
struct Held<'job> {
    order: Order,
    place: Place,
    family: RefCell<system::Family<'job>>,
}

async fn run(order: Order, job: &system::Job, starter: &mut Starter) -> Result<()> {
    let place = Place::of(&order.task)?;
    let pipe = system::serve_pipe(&place.pipe(), true).map_err(|why| format!("{}: its agent runs already, or {why}", order.task))?;
    let (tell, events) = mpsc::unbounded_channel();
    let (end, ended) = oneshot::channel();
    tokio::spawn(serve(place.pipe(), pipe, tell.clone(), end));
    let held = Held { order, place, family: RefCell::new(system::Family::of(job)) };
    let done = tokio::select! {
        done = work(&held, tell, events, starter) => done,
        // The record says that the turn is open, as it is.
        _ = ended => Ok(()),
    };
    held.family.into_inner().end().map_err(|why| format!("something the agent started may still run: {why}"))?;
    done
}

/// Lets the short commands in, each on a pipe of its own.
async fn serve(name: String, mut pipe: NamedPipeServer, tell: Events, end: oneshot::Sender<()>) {
    let end = Arc::new(Mutex::new(Some(end)));
    loop {
        let joined = pipe.connect().await;
        let next = match system::serve_pipe(&name, false) {
            Ok(next) => next,
            Err(why) => return eprintln!("legatus: nobody can join any more: {why}"),
        };
        let guest = std::mem::replace(&mut pipe, next);
        if joined.is_ok() {
            tokio::spawn(answer(guest, tell.clone(), end.clone()));
        }
    }
}

async fn answer(pipe: NamedPipeServer, tell: Events, end: Arc<Mutex<Option<oneshot::Sender<()>>>>) {
    let mut pipe = BufReader::new(pipe);
    let mut line = String::new();
    // One that only waits for the holder's end sends nothing.
    while matches!(pipe.read_line(&mut line).await, Ok(1..)) {
        match serde_json::from_str(&line) {
            Ok(Request::Say(words)) => {
                let (heard, hears) = oneshot::channel();
                let _ = tell.send(Event::Say(words, heard));
                // Without an answer the words did not arrive; the command sees that by the holder's end.
                if hears.await.is_ok() && pipe.write_all(b"\n").await.is_err() {
                    return;
                }
            }
            Ok(Request::Stop) => drop(tell.send(Event::Stop)),
            Ok(Request::End) => {
                if let Some(end) = end.lock().unwrap_or_else(PoisonError::into_inner).take() {
                    let _ = end.send(());
                }
            }
            Err(why) => return eprintln!("legatus: not understood: {why}: {line}"),
        }
        line.clear();
    }
}

/// Starts the agent, has the conversation, and writes down how it ended.
async fn work(held: &Held<'_>, tell: Events, events: mpsc::UnboundedReceiver<Event>, starter: &mut Starter) -> Result<()> {
    let Held { order, place, .. } = held;
    let mut command = Command::new(&order.agent[0]);
    command.args(&order.agent[1..]).current_dir(&order.folder).stdin(Stdio::piped()).stdout(Stdio::piped());
    // The agent gets a console without a window, and what it starts shares that.
    command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    let mut agent = command.spawn().map_err(|why| format!("{}: {why}", order.agent[0]))?;
    let (Some(input), Some(output)) = (agent.stdin.take(), agent.stdout.take()) else { unreachable!("both are piped") };
    let log = OpenOptions::new().create(true).append(true).open(place.file("log")).map_err(|why| format!("log: {why}"))?;

    let mut record = None;
    let (updates, refusals) = (tell.clone(), tell.clone());
    let spoken = Client
        .v1()
        .name("legatus")
        .on_receive_notification(
            async move |told: SessionNotification, _| {
                let _ = updates.send(Event::Update(Box::new(told.update)));
                Ok(())
            },
            on_receive_notification!(),
        )
        .on_receive_request(
            async move |asked: RequestPermissionRequest, responder, _| {
                let what = asked.tool_call.fields.title.clone().unwrap_or_else(|| asked.tool_call.tool_call_id.to_string());
                let _ = refusals.send(Event::Refused(what));
                responder.respond(refuse(&asked))
            },
            on_receive_request!(),
        )
        .connect_with(lines(input, output, log), async |agent| converse(&agent, held, tell, events, starter, &mut record).await)
        .await;

    let gone = match agent.try_wait() {
        Ok(Some(status)) => format!(" (the agent ended: {status})"),
        _ => String::new(),
    };
    let Some(mut record) = record else {
        let why = spoken.err().map_or_else(|| "no conversation".into(), |why| why.to_string());
        return Err(format!("{why}{gone}; see {}", place.file("err").display()));
    };
    if let Err(why) = spoken {
        record.ended = format!("{why}{gone}");
    }
    place.write(&record).map_err(|why| format!("the record could not be written: {why}"))?;
    // Its input is closed now, on which an agent ends by itself. It has answered everything, but what it keeps of the turn it may still be writing.
    agent.wait().await.map(drop).map_err(|why| format!("the agent's end cannot be waited for: {why}"))
}

/// The conversation, from the greeting to the end of the turn.
async fn converse(
    agent: &ConnectionTo<Agent>,
    held: &Held<'_>,
    tell: Events,
    mut events: mpsc::UnboundedReceiver<Event>,
    starter: &mut Starter,
    record: &mut Option<Record>,
) -> std::result::Result<(), Error> {
    let Held { order, place, family } = held;
    let own = Implementation::new("legatus", env!("CARGO_PKG_VERSION"));
    let able = agent.send_request(InitializeRequest::new(ProtocolVersion::V1).client_info(own)).block_task().await?.agent_capabilities;
    let (session, offered) = match &order.session {
        None => {
            let made = agent.send_request(NewSessionRequest::new(&order.folder)).block_task().await?;
            (made.session_id, made.config_options)
        }
        Some(session) => {
            let id = SessionId::new(session.as_str());
            let offered = if able.session_capabilities.resume.is_some() {
                agent.send_request(ResumeSessionRequest::new(id.clone(), &order.folder)).block_task().await?.config_options
            } else if able.load_session {
                agent.send_request(LoadSessionRequest::new(id.clone(), &order.folder)).block_task().await?.config_options
            } else {
                return Err(Error::method_not_found().data("this agent cannot take up a conversation again"));
            };
            (id, offered)
        }
    };
    if order.words.is_some() {
        set_options(agent, &session, offered.unwrap_or_default(), &order.options).await?;
    }
    let record = record.insert(Record {
        agent: order.agent.clone(),
        folder: order.folder.clone(),
        session: session.to_string(),
        options: order.options.clone(),
        holder: std::process::id(),
        open: true,
        ended: String::new(),
        words: String::new(),
        notes: Vec::new(),
    });
    place.write(record).map_err(Error::into_internal_error)?;

    let prompt = |words: String| {
        let tell = tell.clone();
        agent.prepare_request(PromptRequest::new(session.clone(), vec![ContentBlock::from(words)])).on_receiving_result(
            async move |answer| {
                let _ = tell.send(Event::Answered(answer));
                Ok(())
            },
        )
    };
    // Words said during a turn are a prompt of their own, and each prompt has its answer: the turn is over with the last one.
    let mut unanswered = 0;
    let mut speech = Speech::default();
    match &order.words {
        Some(words) => {
            prompt(words.clone())?;
            unanswered += 1;
        }
        None => agent.send_notification(CancelNotification::new(session.clone()))?,
    }
    starter.report(Ok(session.to_string()));
    while unanswered > 0 {
        let Some(event) = events.recv().await else { break };
        match event {
            Event::Update(update) => speech.hear(*update),
            Event::Refused(what) => record.notes.push(format!("it asked for permission and was refused: {what}")),
            Event::Say(words, heard) => {
                prompt(words)?;
                unanswered += 1;
                let _ = heard.send(());
            }
            Event::Stop => {
                // The agent ends its commands, and with them goes the trace to what they started.
                family.borrow_mut().look().map_err(Error::into_internal_error)?;
                agent.send_notification(CancelNotification::new(session.clone()))?;
            }
            Event::Answered(answer) => {
                unanswered -= 1;
                speech.pause();
                if let Err(why) = &answer
                    && unanswered > 0
                {
                    record.notes.push(format!("it did not take what was said: {why}"));
                }
                record.ended = answer.map_or_else(|why| why.to_string(), |answer| name_of(&answer));
            }
        }
    }
    if order.words.is_none() {
        record.ended = "cancelled".into();
    }
    record.words = speech.text;
    record.open = agent.is_incoming_closed();
    family.borrow_mut().look().map_err(Error::into_internal_error)?;
    if !record.open
        && able.session_capabilities.close.is_some()
        && let Err(why) = agent.send_request(CloseSessionRequest::new(session)).block_task().await
    {
        record.notes.push(format!("it did not close the conversation: {why}"));
    }
    Ok(())
}

/// Sets the options and looks at what the agent says they are then: it may refuse a value, or change one option with another.
async fn set_options(
    agent: &ConnectionTo<Agent>,
    session: &SessionId,
    mut offered: Vec<SessionConfigOption>,
    wanted: &[(String, String)],
) -> std::result::Result<(), Error> {
    let now = |offered: &[SessionConfigOption], id: &str| {
        offered.iter().find(|option| option.id.to_string() == id).map(|option| match &option.kind {
            SessionConfigKind::Select(select) => select.current_value.to_string(),
            SessionConfigKind::Boolean(switch) => switch.current_value.to_string(),
            _ => "of a kind that legatus does not know".into(),
        })
    };
    for (id, value) in wanted {
        let switch = offered.iter().any(|option| option.id.to_string() == *id && matches!(option.kind, SessionConfigKind::Boolean(_)));
        let value = match value.parse() {
            Ok(on) if switch => SessionConfigOptionValue::boolean(on),
            _ => SessionConfigOptionValue::value_id(SessionConfigValueId::new(value.as_str())),
        };
        let request = SetSessionConfigOptionRequest::new(session.clone(), SessionConfigId::new(id.as_str()), value);
        let refused = |why: Error| Error::invalid_params().data(format!("the agent did not take the option {id}: {why}"));
        offered = agent.send_request(request).block_task().await.map_err(refused)?.config_options;
    }
    for (id, value) in wanted {
        let is = now(&offered, id);
        if is.as_ref() != Some(value) {
            let is = is.unwrap_or_else(|| "not there".into());
            return Err(Error::invalid_params().data(format!("the option {id} was set to {value} and is {is}")));
        }
    }
    Ok(())
}

/// ACP's own name of the reason, such as `end_turn`.
fn name_of(answer: &PromptResponse) -> String {
    serde_json::to_value(answer.stop_reason).ok().and_then(|name| name.as_str().map(str::to_owned)).unwrap_or_default()
}

/// What an agent may do its own settings say. A question that is left over reaches nobody here, so the answer is no.
fn refuse(asked: &RequestPermissionRequest) -> RequestPermissionResponse {
    let no = [PermissionOptionKind::RejectOnce, PermissionOptionKind::RejectAlways]
        .into_iter()
        .find_map(|kind| asked.options.iter().find(|option| option.kind == kind));
    RequestPermissionResponse::new(no.map_or(RequestPermissionOutcome::Cancelled, |option| {
        RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(option.option_id.clone()))
    }))
}

/// The last message of the agent, put together from its pieces.
#[derive(Default)]
struct Speech {
    text: String,
    id: Option<MessageId>,
    over: bool,
}

impl Speech {
    fn hear(&mut self, update: SessionUpdate) {
        match update {
            SessionUpdate::AgentMessageChunk(ContentChunk { content: ContentBlock::Text(piece), message_id, .. }) => {
                if self.over || message_id != self.id {
                    *self = Speech { id: message_id, ..Speech::default() };
                }
                self.text += &piece.text;
            }
            SessionUpdate::ToolCall(_) => self.pause(),
            _ => {}
        }
    }

    /// Messages without an id are told apart by what comes between them.
    fn pause(&mut self) {
        self.over = self.id.is_none();
    }
}

/// The agent's two pipes as lines, each also written to the log with its time in milliseconds.
fn lines(
    input: ChildStdin,
    output: ChildStdout,
    log: File,
) -> Lines<impl futures::Sink<String, Error = io::Error> + Send + 'static, impl futures::Stream<Item = io::Result<String>> + Send + 'static>
{
    fn note(mut log: &File, sign: char, line: &str) -> io::Result<()> {
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis();
        writeln!(log, "{now} {sign} {line}")
    }
    let log = Arc::new(log);
    let to = futures::sink::unfold((input, log.clone()), async move |(mut input, log), line: String| {
        note(&log, '>', &line)?;
        input.write_all(format!("{line}\n").as_bytes()).await?;
        input.flush().await?;
        Ok((input, log))
    });
    let from = futures::stream::unfold((BufReader::new(output), log), async move |(mut output, log)| {
        let mut line = Vec::new();
        let read = output.read_until(b'\n', &mut line).await;
        let line = String::from_utf8_lossy(&line).trim_end().to_owned();
        match read.and_then(|size| if size == 0 { Ok(None) } else { note(&log, '<', &line).map(|()| Some(line)) }) {
            Ok(None) => None,
            Ok(Some(line)) => Some((Ok(line), (output, log))),
            Err(why) => Some((Err(why), (output, log))),
        }
    });
    Lines::new(Box::pin(to), Box::pin(from))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(text: &str, id: Option<&str>) -> SessionUpdate {
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::from(text)).message_id(id.map(MessageId::new)))
    }

    #[test]
    fn the_last_message_is_kept_whole() {
        let mut speech = Speech::default();
        for piece in [said("I run ", Some("1")), said("it.", Some("1")), said("Do", Some("2")), said("ne.", Some("2"))] {
            speech.hear(piece);
        }
        assert_eq!(speech.text, "Done.");
    }

    #[test]
    fn a_tool_call_parts_messages_that_have_no_id() {
        let mut speech = Speech::default();
        let call: SessionUpdate =
            serde_json::from_str(r#"{"sessionUpdate":"tool_call","toolCallId":"1","title":"run"}"#).expect("a tool call");
        for piece in [said("I run it.", None), call, said("Do", None), said("ne.", None)] {
            speech.hear(piece);
        }
        assert_eq!(speech.text, "Done.");
    }
}
