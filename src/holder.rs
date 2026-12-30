//! The holder: one process for each agent that works. It starts the agent, speaks with it over the agent's standard input and output, and
//! serves the pipe on which the short commands join. It ends with the agent's turn, and takes along all that the agent started.

mod claude;
pub(crate) mod codex;
mod messages;

pub(crate) use messages::Live;

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::pin::{Pin, pin};
use std::process::{ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;
use std::{env, mem};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    CancelNotification, CloseSessionRequest, ContentBlock, ContentChunk, Implementation, InitializeRequest, LoadSessionRequest, MessageId,
    NewSessionRequest, PermissionOptionKind, PromptRequest, PromptResponse, RequestPermissionOutcome, RequestPermissionRequest,
    RequestPermissionResponse, ResumeSessionRequest, SelectedPermissionOutcome, SessionConfigId, SessionConfigKind, SessionConfigOption,
    SessionConfigOptionValue, SessionConfigSelect, SessionConfigSelectOptions, SessionConfigValueId, SessionId, SessionNotification,
    SessionUpdate, SetSessionConfigOptionRequest,
};
use agent_client_protocol::{
    Agent, Client, Error, ErrorCode, JsonRpcRequest, JsonRpcResponse, Lines, on_receive_notification, on_receive_request,
};
use futures::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::{mpsc, oneshot, watch};

use crate::guard::{Guard, Watch};
use crate::record::{Place, Record};
use crate::{Result, system};

/// What a holder is started with, one line of JSON on its standard input.
#[derive(Serialize, Deserialize)]
pub struct Order {
    pub on_turn: Vec<String>,
    pub chat: Option<crate::api::Chat>,
    pub task: String,
    pub agent: Vec<String>,
    pub client_name: Option<String>,
    pub folder: PathBuf,
    /// The conversation to take up again.
    pub session: Option<String>,
    /// Options of the conversation, such as the model, each with the value it is to have.
    pub options: Vec<(String, String)>,
    /// Variables that the agent gets beside those of whoever starts the holder.
    pub environment: Vec<(String, Option<String>)>,
    /// Without words the conversation is taken up only to end the turn that is still open in it.
    pub words: Option<String>,
    pub files: Option<String>,
}

/// What a holder answers to its order, one line on its standard output: the conversation, once the agent has the words, or why there is none.
pub type Report = Result<String>;

/// One request per line. Say gets an empty acknowledgement, Wait gets API rate notices, and the holder's exit answers a stop.
#[derive(Serialize, Deserialize)]
pub enum Request {
    Read,
    Wait,
    Say(String),
    SayFiles(String, String),
    /// Cancel the turn, and end when the agent has said that it is over.
    Stop,
    /// End without asking the agent.
    End,
}

type Receipt = oneshot::Sender<Result<()>>;

#[derive(Debug, Clone, Serialize, Deserialize, JsonRpcRequest)]
#[request(method = "_session/steering", response = SteeringReply)]
struct Steer {
    #[serde(flatten)]
    request: PromptRequest,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonRpcResponse)]
pub(crate) struct SteeringReply {
    outcome: String,
}

/// What the holder waits for, in the order in which it came.
pub(crate) enum Event {
    Update(Box<SessionUpdate>),
    /// Something that whoever waits should know.
    Note(String),
    Answered(std::result::Result<PromptResponse, Error>),
    Say(String, Option<String>, Receipt),
    Steered(String, Receipt, std::result::Result<SteeringReply, Error>),
    Stop,
}

type Events = mpsc::UnboundedSender<Event>;

pub fn hold() -> ExitCode {
    let mut starter = Starter(true);
    let done = take_order().and_then(|order| {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|why| why.to_string())?;
        runtime.block_on(run(order, &mut starter))
    });
    let Err(why) = done else { return ExitCode::SUCCESS };
    // Nobody waits for a first word any more, so the file for errors is where somebody may look.
    if !starter.report(Err(why.clone())) {
        eprintln!("legatus: {why}");
    }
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
pub(crate) struct Starter(bool);

impl Starter {
    /// False when it has had its word already, or was ended while it waited; the agent works all the same.
    pub(crate) fn report(&mut self, report: Report) -> bool {
        mem::take(&mut self.0) && writeln!(io::stdout(), "{}", serde_json::to_string(&report).expect("two texts are JSON")).is_ok()
    }
}

/// What one holder has in hand.
struct Held {
    order: Order,
    place: Place,
    live: Live,
    /// The task's record of a turn that is still open.
    left: Option<Record>,
    mark: String,
    job: &'static system::Job,
    /// The agent has gone, and with it all that it had started.
    alone: Arc<AtomicBool>,
}

impl Held {
    fn begin(&self, session: String) -> io::Result<Record> {
        let order = &self.order;
        self.live.turn();
        let mut record = Record {
            on_turn: order.on_turn.clone(),
            end_pending: !order.on_turn.is_empty(),
            recent: Some(self.live.snapshot()),
            chat: None,
            agent: order.agent.clone(),
            client_name: order.client_name.clone(),
            folder: order.folder.clone(),
            session,
            options: order.options.clone(),
            environment: order.environment.clone(),
            holder: std::process::id(),
            open: order.on_turn.is_empty(),
            ended: String::new(),
            words: String::new(),
            notes: Vec::new(),
        };
        self.place.write(&record)?;
        if record.end_pending {
            record.notify("start", self.place.task())?;
            record.open = true;
            self.place.write(&record)?;
        }
        Ok(record)
    }
}

async fn run(order: Order, starter: &mut Starter) -> Result<()> {
    let place = Place::of(&order.task)?;
    let pipe = system::Listener::bind(&place.name(), place.task()).map_err(|why| match why.kind() {
        io::ErrorKind::AddrInUse => "its agent runs already; say gives it words".into(),
        _ => format!("its pipe could not be made: {why}"),
    })?;
    // From here on the task is this holder's alone.
    let mut previous = place.read()?;
    if let Some(old) = previous.as_mut().filter(|old| old.end_pending) {
        system::end_family(None, &place.mark()).map_err(|why| why.to_string())?;
        place.finish(old)?;
    }
    if previous.as_ref().is_some_and(Record::pending_batch) {
        return Err("this batch still needs wait to collect its results".into());
    }
    if let Some(record) = &previous {
        crate::api::usage::preserve(&place, record)?;
    }
    let prior = previous.as_ref().filter(|old| order.session.as_ref() == Some(&old.session));
    let live = Live::new(prior.map(Record::recent));
    if order.chat.is_some() {
        let (tell, events) = mpsc::unbounded_channel();
        let (end, ended) = oneshot::channel();
        let (progress, updates) = watch::channel(String::new());
        tokio::spawn(serve(pipe, tell, end, live.clone(), Some(updates)));
        return crate::api::run(place, order, previous, starter, events, ended, (progress, live)).await;
    }
    let left = previous.filter(|kept| kept.open);
    if left.is_none() && order.words.is_none() {
        starter.report(Ok(String::new()));
        return Ok(());
    }
    let watch = Watch { task: order.task.clone(), mark: place.own_mark(), closes: order.words.is_none() };
    // The guard is not in the job, or it would end with it.
    let guard = Guard::start(&watch).map_err(|why| format!("its guard could not be started: {why}"))?;
    // Letting go of the job ends this process too, so nobody ever does.
    let job: &'static system::Job = Box::leak(Box::new(system::Job::enter()?));
    if left.is_some() {
        system::end_family(None, &place.mark()).map_err(|why| format!("what its last agent started may still run: {why}"))?;
    }
    // Claude's running turn lives only in its process. No new prompt or process is needed to settle it.
    if order.words.is_none() && claude::is_cli(&order.agent) {
        let mut record = left.expect("an open turn");
        record.open = false;
        place.write(&record).map_err(|why| why.to_string())?;
        starter.report(Ok(record.session));
        guard.dismiss();
        return Ok(());
    }
    if order.session.is_none() {
        for file in ["log", "err"].map(|ending| place.file(ending)) {
            File::create(&file).map_err(|why| format!("{}: {why}", file.display()))?;
        }
    }
    let (tell, events) = mpsc::unbounded_channel();
    let (end, ended) = oneshot::channel();
    tokio::spawn(serve(pipe, tell.clone(), end, live.clone(), None));
    let held = Held { order, place, left, live, mark: watch.mark, job, alone: Arc::default() };
    let done = tokio::select! {
        done = work(&held, tell, events, starter) => done,
        // The record says that the turn is open, as it is, but not that nobody knows why.
        _ = ended => {
            let own = |kept: &Record| kept.holder == std::process::id() && kept.ended.is_empty();
            if let Some(kept) = held.place.read()?.filter(own) {
                let _ = held.place.write(&Record { ended: "it was stopped with --now".into(), recent: Some(held.live.snapshot()), ..kept });
            }
            Err("it was stopped with --now".into())
        }
    };
    if !held.alone.load(Ordering::Relaxed) {
        system::end_family(Some(job), &held.mark).map_err(|why| format!("something the agent started may still run: {why}"))?;
    }
    guard.dismiss();
    if !held.order.on_turn.is_empty()
        && let Some(mut record) = held.place.read()?
    {
        held.place.finish(&mut record)?;
    }
    done
}

/// Lets the short commands in, each on a pipe of its own.
async fn serve(mut pipe: system::Listener, tell: Events, end: oneshot::Sender<()>, live: Live, updates: Option<watch::Receiver<String>>) {
    let end = Arc::new(Mutex::new(Some(end)));
    loop {
        match pipe.accept().await {
            Ok(Some(guest)) => {
                tokio::spawn(answer(guest, tell.clone(), end.clone(), live.clone(), updates.clone()));
            }
            Ok(None) => continue,
            Err(why) => return eprintln!("legatus: nobody can join any more: {why}"),
        }
    }
}

async fn answer(
    pipe: system::Guest,
    tell: Events,
    end: Arc<Mutex<Option<oneshot::Sender<()>>>>,
    live: Live,
    updates: Option<watch::Receiver<String>>,
) {
    let mut pipe = BufReader::new(pipe);
    let mut line = String::new();
    // One that only waits for the holder's end sends nothing.
    while matches!(pipe.read_line(&mut line).await, Ok(1..)) {
        match serde_json::from_str(&line) {
            Ok(Request::Read) => {
                let mut reply = serde_json::to_vec(&live.snapshot()).expect("messages are JSON");
                reply.push(b'\n');
                let _ = pipe.write_all(&reply).await;
                return;
            }
            Ok(Request::Wait) => {
                let Some(mut status) = updates else { return };
                loop {
                    let current = status.borrow_and_update().clone();
                    if !current.is_empty() && pipe.write_all(current.as_bytes()).await.is_err() {
                        return;
                    }
                    tokio::select! {
                        changed = status.changed() => if changed.is_err() { return },
                        _ = pipe.read_line(&mut line) => return,
                    }
                }
            }
            Ok(message @ (Request::Say(_) | Request::SayFiles(..))) => {
                let (words, files) = match message {
                    Request::Say(words) => (words, None),
                    Request::SayFiles(words, files) => (words, Some(files)),
                    _ => unreachable!(),
                };
                let (heard, hears) = oneshot::channel();
                let _ = tell.send(Event::Say(words, files, heard));
                // Without an answer the words did not arrive; the command sees that by the holder's end.
                if let Ok(result) = hears.await {
                    let mut reply = result.err().unwrap_or_default().replace(['\r', '\n'], " ");
                    reply.push('\n');
                    if pipe.write_all(reply.as_bytes()).await.is_err() {
                        return;
                    }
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
async fn work(held: &Held, tell: Events, events: mpsc::UnboundedReceiver<Event>, starter: &mut Starter) -> Result<()> {
    let Held { order, place, .. } = held;
    // A program that was named by a path from here is found again from here, wherever it is spoken to.
    env::set_current_dir(&order.folder).map_err(|why| format!("{}: {why}", order.folder.display()))?;
    let mut command = system::agent(&order.agent[0], &order.environment);
    command.args(&order.agent[1..]).stdin(Stdio::piped()).stdout(Stdio::piped());
    let claude = claude::is_cli(&order.agent);
    let mut record = None;
    if claude {
        claude::configure(&mut command, order)?;
        // Claude only announces its id after the prompt. Choose it up front when the caller needs it.
        if !order.on_turn.is_empty() {
            let session = order.session.clone().unwrap_or_else(|| {
                let id = uuid::Uuid::new_v4().to_string();
                command.arg("--session-id").arg(&id);
                id
            });
            record = Some(held.begin(session).map_err(|why| why.to_string())?);
        }
    }
    for (name, value) in &order.environment {
        if let Some(value) = value {
            command.env(name, value);
        } else {
            command.env_remove(name);
        }
    }
    let mut marks = env::var_os(system::AGENTS).unwrap_or_default();
    marks.push(&held.mark);
    command.env(system::AGENTS, marks);

    let mut agent = command.spawn().map_err(|why| format!("{}: {why}", order.agent[0]))?;
    let (Some(input), Some(output)) = (agent.stdin.take(), agent.stdout.take()) else { unreachable!("both are piped") };
    let log = OpenOptions::new().create(true).append(true).open(place.file("log")).map_err(|why| format!("log: {why}"))?;

    // Whatever the agent has started may hold the agent's output open, and nobody would see that the agent itself has gone. So all of it ends with the
    // agent, and the last lines are still read.
    let (job, mark, alone) = (held.job, held.mark.clone(), held.alone.clone());
    let mut end = tokio::spawn(async move {
        let status = agent.wait().await;
        // Who can't be ended here is named when the holder tries once more.
        alone.store(system::end_family(Some(job), &mark).is_ok(), Ordering::Relaxed);
        status
    });

    let (pipes, finish) = lines(input, output, log, tell.clone());
    let spoken = if claude {
        claude::converse(pipes, held, events, starter, &mut record).await
    } else if codex::is_server(&order.agent) {
        codex::converse(pipes, held, events, starter, &mut record).await
    } else {
        acp(pipes, held, tell, events, starter, &mut record).await
    };

    let gone = finish.await;
    // An interrupt stops generation. Claude may still be waiting for background processes even with stdin closed.
    if claude && !gone && (spoken.is_err() || record.as_ref().is_some_and(|r| r.ended == "cancelled")) {
        system::end_family(Some(held.job), &held.mark).map_err(|why| why.to_string())?;
    }
    // Who has closed its output has ended, or is about to, since its input is closed now as well.
    let status = if gone { Some((&mut end).await) } else { None };
    let waited = status.is_some();
    let why = match (status, spoken) {
        (Some(Ok(Ok(status))), _) => Some(format!("the agent ended before its turn did ({status})")),
        (_, Err(why)) => Some(why),
        (_, Ok(())) => None,
    };
    let Some(mut record) = record.filter(|_| !starter.0) else {
        let why = why.unwrap_or_else(|| "it had no conversation".into());
        return Err(format!("{why}; see {} and the file .err beside it", place.file("log").display()));
    };
    if let Some(why) = why
        && record.open
    {
        record.ended = why;
    }
    // An agent may answer that a turn is over before it has written that down itself. Its own end comes now that its input is closed.
    // Until then the turn counts as open: whoever is ended in between leaves it to the next one.
    let over = !mem::replace(&mut record.open, true);
    if order.words.is_some() {
        record.recent = Some(held.live.snapshot());
    }
    let written = place.write(&record);
    if !waited {
        end.await.map_err(|why| why.to_string())?.map_err(|why| format!("the agent's end cannot be waited for: {why}"))?;
    }
    record.open = !over;
    let written = if over { written.and_then(|()| place.write(&record)) } else { written };
    written.map_err(|why| format!("how the turn ended could not be written down: {why}"))
}

async fn acp(
    pipes: Pipes,
    held: &Held,
    tell: Events,
    events: mpsc::UnboundedReceiver<Event>,
    starter: &mut Starter,
    record: &mut Option<Record>,
) -> Result<()> {
    let (updates, refusals) = (tell.clone(), tell.clone());
    Client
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
                let _ = refusals.send(Event::Note(format!("it asked for permission and was refused: {what}")));
                responder.respond(refuse(&asked))
            },
            on_receive_request!(),
        )
        .connect_with(Lines::new(pipes.to, pipes.from), async |agent| converse(&agent, held, tell, events, starter, record).await)
        .await
        .map_err(|why| told(&why))
}

/// An agent that is not signed in says so in an error of its own.
fn told(why: &Error) -> String {
    match why.code {
        ErrorCode::AUTH_REQUIRED => format!("the agent is not signed in, which its own program can do: {why}"),
        _ => why.to_string(),
    }
}

/// Keep incoming words until the first prompt, and let a stop cancel even a stalled handshake.
/// Discard updates from before the prompt: an agent may tell the whole conversation again on resume.
async fn while_opening<T>(
    opening: impl Future<Output = T>,
    events: &mut mpsc::UnboundedReceiver<Event>,
    can_stop: bool,
) -> Option<(T, std::collections::VecDeque<Event>)> {
    let mut early = std::collections::VecDeque::new();
    let mut opening = pin!(opening);
    loop {
        tokio::select! {
            biased;
            Some(event) = events.recv() => match event {
                Event::Stop if can_stop => return None,
                Event::Say(..) | Event::Note(_) => early.push_back(event),
                _ => {}
            },
            opened = &mut opening => return Some((opened, early)),
        }
    }
}

/// The conversation, from the greeting to the end of the turn.
async fn converse(
    agent: &ConnectionTo<Agent>,
    held: &Held,
    tell: Events,
    mut events: mpsc::UnboundedReceiver<Event>,
    starter: &mut Starter,
    kept: &mut Option<Record>,
) -> std::result::Result<(), Error> {
    let Held { order, left, .. } = held;
    let (opened, early) = while_opening(open(agent, order), &mut events, order.words.is_some())
        .await
        .ok_or_else(|| Error::request_cancelled().data("it was stopped before it had the words"))?;
    let Some((session, can_close, steering)) = opened? else {
        // It has forgotten the conversation, and the open turn with it.
        *kept = left.clone().map(|left| Record { open: false, ..left });
        starter.report(Ok(String::new()));
        return Ok(());
    };
    // Only what was left open in this conversation can be ended in it.
    if left.as_ref().is_some_and(|left| left.session == session.to_string()) {
        agent.send_notification(CancelNotification::new(session.clone()))?;
    }
    let Some(words) = &order.words else {
        starter.report(Ok(session.to_string()));
        close(agent, session, can_close).await?;
        *kept = left.clone().map(|left| Record { open: false, ..left });
        return Ok(());
    };
    let record = kept.insert(held.begin(session.to_string()).map_err(Error::into_internal_error)?);

    let prompt = |words: String| {
        let tell = tell.clone();
        agent.prepare_request(PromptRequest::new(session.clone(), vec![ContentBlock::from(words)])).on_receiving_result(
            async move |answer| {
                let _ = tell.send(Event::Answered(answer));
                Ok(())
            },
        )
    };
    // A steer belongs to the running prompt. Its receipt may arrive after that prompt's answer.
    let mut unanswered = 1;
    let mut steering_now = 0;
    let mut deferred = std::collections::VecDeque::<(String, Receipt)>::new();
    let mut speech = Speech::new(held.live.clone());
    let mut stopping = false;
    prompt(words.clone())?;
    starter.report(Ok(session.to_string()));
    for event in early {
        let _ = tell.send(event);
    }
    while unanswered > 0 || steering_now > 0 || !deferred.is_empty() {
        if unanswered == 0
            && let Some((words, heard)) = deferred.pop_front()
        {
            held.live.turn();
            prompt(words)?;
            unanswered += 1;
            let _ = heard.send(Ok(()));
        }
        let Some(event) = events.recv().await else { break };
        match event {
            Event::Update(update) => speech.hear(*update),
            Event::Note(note) => record.notes.push(note),
            // After a stop they would begin a new turn. Whoever says them sees that the holder ends, and takes the agent up again.
            Event::Say(..) if stopping => {}
            Event::Say(words, _, heard) if steering => {
                let mut request = PromptRequest::new(session.clone(), vec![ContentBlock::from(words.clone())]);
                // An idle agent must leave the words with us. Only a prompt gives us a turn to wait for.
                request.meta = Some([("steering".into(), serde_json::json!({"idleBehavior":"promptRequired"}))].into_iter().collect());
                let notify = tell.clone();
                agent.prepare_request(Steer { request }).on_receiving_result(async move |answer| {
                    let _ = notify.send(Event::Steered(words, heard, answer));
                    Ok(())
                })?;
                steering_now += 1;
            }
            Event::Steered(words, heard, answer) => {
                steering_now -= 1;
                let result = match answer {
                    Ok(reply) if reply.outcome == "injected" => Ok(()),
                    Ok(reply) if reply.outcome == "promptRequired" && !stopping => {
                        deferred.push_back((words, heard));
                        continue;
                    }
                    Ok(reply) => Err(format!("steering: {}", reply.outcome)),
                    Err(why) => Err(told(&why)),
                };
                let _ = heard.send(result);
            }
            Event::Say(words, _, heard) => {
                if unanswered == 0 {
                    held.live.turn();
                }
                prompt(words)?;
                unanswered += 1;
                let _ = heard.send(Ok(()));
            }
            Event::Stop => {
                stopping = true;
                for (_, heard) in deferred.drain(..) {
                    let _ = heard.send(Err("stopped before the message arrived".into()));
                }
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
                record.ended = answer.map_or_else(|why| told(&why), |answer| name_of(&answer));
            }
        }
    }
    if speech.spoken {
        record.words = held.live.snapshot().latest;
    }
    record.open = agent.is_incoming_closed();
    if !record.open
        && let Err(why) = close(agent, session, can_close).await
    {
        record.notes.push(format!("it did not close the conversation: {why}"));
    }
    Ok(())
}

/// Greets the agent and opens the conversation. Gives it with whether the agent can close one, or None when the agent is only to end an open turn
/// and keeps no conversations.
async fn open(agent: &ConnectionTo<Agent>, order: &Order) -> std::result::Result<Option<(SessionId, bool, bool)>, Error> {
    let own = Implementation::new(order.client_name.as_deref().unwrap_or("legatus"), env!("CARGO_PKG_VERSION"));
    let greeting = agent.send_request(InitializeRequest::new(ProtocolVersion::V1).client_info(own)).block_task().await?;
    let steering = greeting.meta.as_ref().and_then(|meta| meta.get("steering")).is_some_and(|v| v["supported"] == true);
    let able = greeting.agent_capabilities;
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
            } else if order.words.is_none() {
                return Ok(None);
            } else {
                return Err(Error::method_not_found().data("this agent cannot take up a conversation again"));
            };
            (id, offered)
        }
    };
    if order.words.is_some() {
        set_options(agent, &session, offered.unwrap_or_default(), &order.options).await?;
    }
    Ok(Some((session, able.session_capabilities.close.is_some(), steering)))
}

async fn close(agent: &ConnectionTo<Agent>, session: SessionId, can_close: bool) -> std::result::Result<(), Error> {
    if can_close {
        agent.send_request(CloseSessionRequest::new(session)).block_task().await?;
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
    let mut set = Vec::new();
    for (id, wanted) in wanted {
        let find = |name: &str| offered.iter().find(|option| option.id.to_string() == name);
        let option = match id.as_str() {
            "effort" => ["effort", "reasoning_effort", "thought_level"].into_iter().find_map(find),
            _ => find(id),
        };
        let id = option.map(|option| option.id.to_string()).unwrap_or_else(|| id.clone());
        let (value, sent) = match option.map(|option| &option.kind) {
            Some(SessionConfigKind::Select(select)) => {
                let value = value_of(select, wanted);
                let sent = SessionConfigOptionValue::value_id(SessionConfigValueId::new(value.as_str()));
                (value, sent)
            }
            Some(SessionConfigKind::Boolean(_)) if let Ok(on) = wanted.parse() => (wanted.clone(), SessionConfigOptionValue::boolean(on)),
            _ => return Err(not_taken(&id, wanted, &offered, None)),
        };
        let request = SetSessionConfigOptionRequest::new(session.clone(), SessionConfigId::new(id.as_str()), sent);
        offered = match agent.send_request(request).block_task().await {
            Ok(set) => set.config_options,
            Err(why) => return Err(not_taken(&id, wanted, &offered, Some(why))),
        };
        set.push((id, value));
    }
    for (id, value) in set {
        let is = offered.iter().find(|option| option.id.to_string() == id).map(|option| match &option.kind {
            SessionConfigKind::Select(select) => select.current_value.to_string(),
            SessionConfigKind::Boolean(switch) => switch.current_value.to_string(),
            _ => "of a kind that legatus does not know".into(),
        });
        if is.as_ref() != Some(&value) {
            let is = is.unwrap_or_else(|| "not there".into());
            return Err(Error::invalid_params().data(format!("the option {id} was set to {value} and is {is}")));
        }
    }
    Ok(())
}

/// Every value that an option can have, with the name that the agent shows for it.
fn values(select: &SessionConfigSelect) -> Vec<(String, &str)> {
    let all = match &select.options {
        SessionConfigSelectOptions::Ungrouped(options) => options.iter().collect(),
        SessionConfigSelectOptions::Grouped(groups) => groups.iter().flat_map(|group| &group.options).collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    all.into_iter().map(|option| (option.value.to_string(), option.name.as_str())).collect()
}

/// A person knows a model by the name that is shown, a script by its value. What is neither goes to the agent as it is, which may know better.
fn value_of(select: &SessionConfigSelect, wanted: &str) -> String {
    let all = values(select);
    let by_value = all.iter().find(|(value, _)| value.eq_ignore_ascii_case(wanted));
    let found = by_value.or_else(|| all.iter().find(|(_, name)| name.eq_ignore_ascii_case(wanted)));
    found.map_or_else(|| wanted.to_owned(), |(value, _)| value.clone())
}

fn not_taken(id: &str, wanted: &str, offered: &[SessionConfigOption], why: Option<Error>) -> Error {
    let offers: Vec<String> = offered
        .iter()
        .map(|option| match &option.kind {
            SessionConfigKind::Select(select) => {
                let values: Vec<String> = values(select).into_iter().map(|(value, _)| value).collect();
                format!("{} ({})", option.id, values.join(", "))
            }
            SessionConfigKind::Boolean(_) => format!("{} (true, false)", option.id),
            _ => option.id.to_string(),
        })
        .collect();
    let why = why.map(|why| format!(": {why}")).unwrap_or_default();
    Error::invalid_params().data(format!("the agent did not take the option {id}={wanted}{why}. It offers {}", offers.join(", ")))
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

/// Where the next piece of an ACP message belongs.
struct Speech {
    live: Live,
    spoken: bool,
    id: Option<MessageId>,
    over: bool,
}

impl Speech {
    fn new(live: Live) -> Self {
        Self { live, spoken: false, id: None, over: true }
    }

    fn hear(&mut self, update: SessionUpdate) {
        match update {
            SessionUpdate::AgentMessageChunk(ContentChunk { content: ContentBlock::Text(piece), message_id, .. })
                if !piece.text.is_empty() =>
            {
                self.live.push(self.over || message_id != self.id, &piece.text);
                self.id = message_id;
                self.spoken |= !piece.text.trim().is_empty();
                self.over = false;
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

struct Pipes {
    to: Pin<Box<dyn futures::Sink<String, Error = io::Error> + Send>>,
    from: futures::stream::BoxStream<'static, io::Result<String>>,
}

/// The protocol borrows the output until it returns. Then the holder can finish reading it.
fn lines(input: ChildStdin, output: ChildStdout, log: File, tell: Events) -> (Pipes, impl Future<Output = bool>) {
    // The agent's work is worth more than the log of it, so a full disk doesn't end the turn.
    let told = AtomicBool::new(false);
    let log = Arc::new(move |sign: char, line: &str| {
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis();
        if let Err(why) = (&log).write_all(format!("{now} {sign} {line}\n").as_bytes())
            && !told.swap(true, Ordering::Relaxed)
        {
            let _ = tell.send(Event::Note(format!("its log has gaps, since it could not be written: {why}")));
        }
    });
    let to = futures::sink::unfold((input, log.clone()), async move |(mut input, log), line: String| {
        log('>', &line);
        input.write_all(format!("{line}\n").as_bytes()).await?;
        input.flush().await?;
        Ok((input, log))
    });
    let from = futures::stream::unfold((BufReader::new(output), log), async move |(mut output, log)| {
        let mut line = Vec::new();
        match output.read_until(b'\n', &mut line).await {
            Ok(0) => None,
            Ok(_) => {
                let line = String::from_utf8_lossy(&line).trim_end().to_owned();
                log('<', &line);
                Some((Ok(line), (output, log)))
            }
            Err(why) => Some((Err(why), (output, log))),
        }
    });
    // A failed write or flush ends the protocol, but the agent's last words may still be in
    // the other pipe. Keep the same stream, including any partially read line, through EOF.
    let broken = Arc::new(AtomicBool::new(false));
    let failed = broken.clone();
    let to = to.sink_map_err(move |why: io::Error| {
        failed.store(why.kind() == io::ErrorKind::BrokenPipe, Ordering::Relaxed);
        why
    });
    let output = Arc::new(tokio::sync::Mutex::new(Box::pin(from.fuse())));
    let mut reader = output.clone().try_lock_owned().expect("the protocol is the first reader");
    let from = futures::stream::poll_fn(move |cx| reader.poll_next_unpin(cx));
    let finish = async move {
        let mut output = output.lock().await;
        if broken.load(Ordering::Relaxed) {
            while let Some(Ok(_)) = output.next().await {}
        }
        output.is_done()
    };
    (Pipes { to: Box::pin(to), from: Box::pin(from) }, finish)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_input_does_not_hide_the_agents_last_line_or_exit() {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            // This very test program can give us one line and exit without ever reading its input.
            let name = "holder::tests::the_last_message_is_kept_whole";
            let mut agent = tokio::process::Command::new(env::current_exe().unwrap())
                .args(["--list", "--exact", name])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let input = agent.stdin.take().unwrap();
            let output = agent.stdout.take().unwrap();
            assert!(agent.wait().await.unwrap().success());

            // The first write fails before the first read. A protocol can now drop both pipes.
            let path = env::temp_dir().join(format!("legatus-pipes-{}.log", std::process::id()));
            let log = File::create_new(&path).unwrap();
            let (tell, _) = mpsc::unbounded_channel();
            let (mut pipes, finish) = lines(input, output, log, tell);
            let failure = pipes.to.send("hello".into()).await.unwrap_err();
            assert_eq!(failure.kind(), io::ErrorKind::BrokenPipe);
            drop(pipes);
            let gone = finish.await;
            let contents = std::fs::read_to_string(&path).unwrap();
            std::fs::remove_file(path).unwrap();
            assert!(gone && contents.contains(&format!(" < {name}")), "{contents}");
        });
    }

    fn said(text: &str, id: Option<&str>) -> SessionUpdate {
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::from(text)).message_id(id.map(MessageId::new)))
    }

    #[test]
    fn the_last_message_is_kept_whole() {
        let mut speech = Speech::new(Live::new(None));
        for piece in [said("I run ", Some("1")), said("it.", Some("1")), said("Do", Some("2")), said("ne.", Some("2"))] {
            speech.hear(piece);
        }
        assert_eq!(speech.live.snapshot().older, "I run it.");
        assert_eq!(speech.live.snapshot().latest, "Done.");
    }

    #[test]
    fn blank_steps_are_silent_but_leading_whitespace_is_kept() {
        let mut speech = Speech::new(Live::new(None));
        speech.hear(said("Checking", Some("step-2")));
        let since = speech.live.snapshot().since;
        speech.hear(said("\n\n\n", Some("step-4")));
        speech.hear(said("\n\n", Some("step-6")));
        assert_eq!(speech.live.snapshot().since, since);
        speech.hear(said("Blue.", Some("step-6")));
        assert_eq!(speech.live.snapshot().older, "Checking");
        assert_eq!(speech.live.snapshot().latest, "\n\nBlue.");
    }

    #[test]
    fn a_tool_call_parts_messages_that_have_no_id() {
        let mut speech = Speech::new(Live::new(None));
        let call: SessionUpdate =
            serde_json::from_str(r#"{"sessionUpdate":"tool_call","toolCallId":"1","title":"run"}"#).expect("a tool call");
        for piece in [said("I run it.", None), call, said("Do", None), said("ne.", None)] {
            speech.hear(piece);
        }
        assert_eq!(speech.live.snapshot().older, "I run it.");
        assert_eq!(speech.live.snapshot().latest, "Done.");
    }
}
