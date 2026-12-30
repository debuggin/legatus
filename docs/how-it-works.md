# How it works

Legatus talks to Codex, Claude Code and ACP agents over standard input and output, and somebody has to hold those open for as long as the agent
works. Your shell can't, because you want it back. So Legatus leaves two small processes behind for each agent, and the commands
are only visitors.

```mermaid
flowchart LR
    you["start, read, say, wait, stop"] -- local connection --> holder
    holder -- Codex app-server, Claude stream-json or ACP --> agent
    agent --> scripts["whatever it starts"]
    guard -. watches .-> holder
```

## The holder

The holder starts the command after `--` and writes the log. It talks directly to `codex app-server`,
`claude` or an ACP agent such as `agy acp`.
Commands connect locally under your user account. The task name and its folder identify one holder,
however many shells try to start it. Windows gives out the first instance of a named pipe once.
Linux and macOS use a Unix socket in a private folder under `/tmp`. The holder locks a file for
its lifetime. A command waits on that file, so even a new holder of the same name cannot keep it waiting.
The system releases the lock on exit, including after a crash.

With Codex, the holder opens a thread with `thread/start` or takes up an existing one with `thread/resume`.
It checks the requested model and effort before sending `turn/start`. The reply gives it the turn ID to use
for `turn/steer` when you say more and `turn/interrupt` when you stop it. The holder joins `item/agentMessage/delta`
pieces and takes the final text of the same message from `item/completed`. Even after an interrupt, it waits
for `turn/completed` before closing the server's input.

For Claude Code the holder sends user messages to one `claude -p` process with `stream-json` input and output.
It takes the session ID from `system/init` and passes it back with `--resume`. The stream reports the current
background tasks in `background_tasks_changed`. A `result` while that list is nonempty leaves the stream open.
The command's completion can trigger another answer, which also comes over that stream. A stop sends an
`interrupt` control request and ends the process family when Claude replies. After a crash, the old process
and its commands are gone, so closing the record requires no new prompt.

For [`read`](commands.md#read), the holder keeps the last two messages in memory and notes when it last heard words.
It groups ACP text by message ID or, where there is none, by tool calls and prompt endings. Each chat answer is one message.
The holder sends a copy to the command and saves it in the record at the end. Reading never searches the log.

When an ACP agent advertises `_meta.steering.supported`, the holder sends mid-turn words with `_session/steering`.
An `injected` reply acknowledges the words. The original prompt still owns the answer. The holder asks for
`idleBehavior: promptRequired` so that if the agent has gone idle, the holder can send the words once as a regular
prompt after the previous prompt returns. Other agents receive a regular prompt for every message.

After the last prompt and steering reply, the holder writes down the last words, closes the conversation, closes the agent's input and waits until
the agent has ended by itself. That last step matters. Antigravity, for one, answers that a turn is cancelled and the
conversation closed a little before it has written that down, and nothing in ACP says when it has. If you end it right after
its answer, it still believes that it's working.

The holder ends with the turn. Nothing stays in memory until you have something to say again.

## A chat request

An API task uses the same local connection and record. Its holder makes the HTTP requests itself. There is no local agent to
supervise and no remote session to reopen. Before each turn, the holder checks the whole outgoing conversation if
scanning is enabled. Tasks sharing a base URL reuse the `GET models` list in the configuration folder for five minutes,
refreshing it sooner if damaged or missing the requested model. For Chat Completions the holder sends the messages to `POST chat/completions` and records
`context_length` (also called `context_window`) and asks for the advertised `max_output_tokens` as `max_tokens`.
If the service advertises `max_completion_tokens` instead, the request uses that name. Without an advertised
output length it leaves the field out. For Claude it follows model list pages and uses the advertised `max_tokens`,
which the Messages API requires. The Anthropic Rust SDK supplies the request types and API version. Legatus sends
`POST messages` through the same HTTP client as Chat Completions.

The holder requests a stream with usage counts so that an idle proxy can see the answer arriving. It also accepts a
single JSON response. It reads through the final usage event to `[DONE]` or Claude's `message_stop`.
Claude's cumulative usage updates replace only the counters present in each event. If the stream breaks or
you stop it, `wait` prints the text received so far and returns 1. Legatus sets no deadline on the answer or its pauses.

On HTTP 429 the holder waits for `Retry-After` (seconds or an HTTP date). Without that header it starts at one
second and doubles the delay on successive refusals. Each task waits independently. The holder gives every
`wait` the current reason and any new waits. A stop drops the request or timer. The remote service may still
charge for work it has done.

## Remote batches

The holder submits a Claude batch directly. For OpenAI it uploads a JSON Lines file with purpose `batch`, then
submits that file ID for the service's 24-hour completion window. It saves the returned ID and names and exits.
`wait` polls the service using `Retry-After` when supplied and one minute otherwise. A file lock gives one waiter
at a time the download, leaving `stop` free to request cancellation. The lock is released when the waiter exits.
The collector streams result lines, matches them against the submitted names and records each failure.
It replaces the batch's usage counts as a unit so a second collection cannot add them twice.

## The end of everything the agent started

On Windows the holder joins a job and keeps the only handle to it. Windows ends the job's processes
when the holder goes away. Some Microsoft Store programs move to another job.

On Linux and macOS the holder starts a new session. The agent and its children run in a separate
process group from the holder and guard. The holder or its guard can find members of that session
even after their parent exits. Linux uses process file descriptors for signalling and waiting.
macOS registers for process exit with `kqueue` before sending the signal.

On all three systems the agent inherits a mark in `LEGATUS_AGENTS`. Nested agents add their own.
The mark identifies work that has left the original job or session. A program that both detaches
and removes or hides this variable can escape cleanup.

All of that ends together with the agent, also when the agent crashes. It has to: a script that runs on would keep the agent's
output open, and the holder would go on listening to somebody who isn't there any more.

## The guard

A holder that is killed can't tidy up any more. That is the guard's work. All it does is wait for the end of the holder. If the
holder didn't get to finish, the guard ends whatever carries the mark, and then has the open turn closed: a new holder takes up
the conversation, cancels any remaining turn, says nothing else, and ends. With Codex, the turn ended with
the old server, so there is nothing to interrupt on the new one.

If the guard is gone as well, because the power went, the turn stays open. A `read` only shows the saved record.
The next `start`, `say`, `wait` or `stop` on the task takes care of the open turn. Every guard, when it begins, looks
through the folder for turns that others have left open.

## What is written, and what isn't

The record of a task is written beside the old one, brought to the disk and then renamed, so there is always a whole one, even
after a power cut. The log only ever grows at its end. If it can't be written, the agent's work is worth more than the log of
it, and goes on.

Of the environment, only the variables that you name with `--env` are written down. Anything else could be a key.
