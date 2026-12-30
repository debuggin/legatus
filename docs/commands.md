# The commands

```sh
legatus start build-fix "Find out why the build fails and repair it." -- agy acp
legatus read build-fix
legatus say build-fix "The compiler was updated yesterday, look there first."
legatus read build-fix
legatus wait build-fix
```

You speak of an agent by the name of its task, which you choose when you start it. It may have letters, digits, dots, `_` and
`-`, and begins with a letter or a digit. Legatus begins its own lines with that name and prints the agent's words as they came.
A command returns 0 when it did what you asked. Otherwise it
writes the reason to standard error and returns 1, or 2 when it can't tell which command you meant. `legatus help` lists them
all. `legatus --version` prints the version of Legatus.

## start

```sh
legatus start build-fix "Find out why the build fails and repair it." -- agy acp
```

This starts the agent in the folder you are in and gives it its first words. It comes back as soon as the agent has them, and
prints the agent's own name for the conversation:

```
build-fix: it works, session 7c1fe0f2-88a5-4a4e-9a39-0c53a8a8a2a1
```

The command after `--` starts the agent. The examples use shell syntax shared by PowerShell, Bash and Zsh.

For a local agent, `--on-turn PROGRAM --on-turn ARG` before the prompt runs a command directly. Repeat the option for each
argument. Legatus appends `start TASK SESSION` before giving the agent its first words and `end TASK SESSION` after its
processes have gone. A nonzero start withholds the words and reports standard error. A resumed holder uses the same
command. A message to a running holder does not start another one.

Use absolute paths. The command and its arguments stay in the record, so keep credentials out of them. Make end safe to
repeat, including after an interrupted or refused start. The record keeps `end_pending` until end succeeds. After a power
loss, `legatus reap` runs outstanding ends in this LEGATUS_HOME, skipping busy holders. A new holder of the same name
also finishes the previous end before starting. Errors go to the task's .err file or the command's standard error.
Use the agent's executable name on your `PATH` or a path from the folder where you start it.
On Linux and macOS a program in the current folder needs its `./` prefix.

```sh
legatus start codex-sum --model gpt-6.3-astra --effort high "What is 13 plus 8? Reply with the number only." -- codex app-server
legatus start claude-sum --model opus --effort high "What is 12 plus 5? Reply with the number only." -- claude
legatus start agy-sum --model gemini-4-neon --effort medium "What is 7 plus 8? Reply with the number only." -- agy acp
```

Between the name and the first words you can say more, in any order:

- `--session ID` goes on with a conversation that the agent had earlier, instead of a new one.
- `--model ID` and `--effort LEVEL` select the model and reasoning effort. Legatus passes them to Claude Code's CLI.
  For Codex and ACP it checks both against the agent's reply.
  For ACP, it recognizes the effort options `effort`, `reasoning_effort` and `thought_level`.
- `--client-name "Build runner"` tells Codex or an ACP agent which client started it. The default is `legatus`.
  Hooks can use this name to distinguish launchers. Legatus keeps it for later turns.
- `--set OPTION=VALUE` sets something that the agent offers over ACP, such as its model. You can give the value or the name that
  the agent shows for it, in small or capital letters. The option's own name has to be written as the agent writes it.
  Afterwards Legatus looks at what the agent says the option is. If that isn't what you wanted, nothing is started. An option
  the agent doesn't have is a quick way to see all it offers. `--set "?=?"` ends with the list.
- `--env NAME=VALUE` gives the agent a variable in its environment, for example `--env LOG_LEVEL=debug`.
  `--env NAME` removes a variable even when the shell resuming the session has it set.

You can use `--set` and `--env` as often as you need, and both stay with the agent. Whenever it is taken up again, by whomever,
it has the same folder, options and variables. All other variables are those of the shell that takes it up. We never write those
down, because there are often keys among them. What you name with `--env` is written to the disk as it is, so never put a key
there.

As long as an agent is at work on a task, a second `start` with that name is refused. Afterwards you can use the name again. The
new agent then takes the place of the old one, whose conversation is still in the agent's own store.

## read

```sh
legatus read build-fix
```

```
I found a flag the new compiler refuses.
I removed it and started the tests.
build-fix: at work, 12 minutes without a message
```

You get the agent's last two messages, older first, including the text so far of an unfinished one.
They can span two turns. Your prompts, tool calls and the agent's thoughts stay out. You can read as often as you like.
Each call returns immediately and leaves the conversation alone.

The last line says `at work` or `ended`. The time runs from the latest piece of text, even after the turn ends.
Until the first words of a new turn it runs from the start of that turn. A long command can leave an agent silent for
some time. If it has never spoken, you get just the status line. An unknown task gives `build-fix: no agent has worked on it`.
Use `wait` to collect a batch.

During startup, `read` says it is waiting for the turn to start. If you upgrade while an older holder is running,
you get `build-fix: at work, this holder predates read`. The agent keeps working. You can still `wait` for its answer.
Live messages and timing become available when a new holder takes up the conversation.

## Chat providers

```sh
legatus start labels "Label each row. Finish with END." --with orchard --model pear --ends-with END rows.txt -
legatus wait labels
legatus say labels "Check these extra rows too." --files more.txt
legatus wait labels
```

Use `--with NAME` in place of the agent command. Put the provider options immediately after NAME. Each file contributes
its UTF-8 text in order, separated by a blank line. Only the contents go to the model. A single dash reads standard input.
`say` queues a follow-up if the request is still running. Each answer becomes part of the next request. A failed request
ends the turn and discards any queued messages. Starting the task anew discards its local history.

The [example configuration](../README.md#ask-a-chat-model) belongs in `~/.legatus/config.toml`, or in the directory named
by `LEGATUS_HOME`. Each table under `providers` names one service. For `[providers.orchard]` the settings are as follows.

| Setting | Environment override | Meaning |
|---|---|---|
| `kind` | `LEGATUS_ORCHARD_KIND` | `openai` for Chat Completions or `anthropic` for Claude Messages |
| `url` | `LEGATUS_ORCHARD_URL` | Base URL including any version prefix. Use HTTPS for remote services. |
| `key` | `LEGATUS_ORCHARD_KEY` | The file names a variable with `{ env = "ORCHARD_API_KEY" }`. The override contains the key itself. |
| `prices` | `LEGATUS_ORCHARD_PRICES` | Optional [rates by model](#usage). The override is a JSON object replacing the whole table. |
| `scan` | `LEGATUS_ORCHARD_SCAN` | Write `true` for a third party. Use `false` only when you trust the destination with the full text. |

Choose `--model ID` and optionally `--effort LEVEL` after `--with NAME`, including for batches. They stay with the
conversation. With no model named, Legatus selects a sole model or lists the choices. When upgrading, remove
`model` and `effort` from provider tables and any old `[agents.NAME]` tables before using the API.

Set `private_words = ["Thistlewick", "Amber Orchard"]` once at the top of `config.toml`, before the first table.
Every provider with `scan = true` requires this shared list to have at least one nonblank entry. You can override
it with `LEGATUS_PRIVATE_WORDS` containing a JSON array of strings. Each entry matches a whole word or
phrase, ignoring case. Letters, digits and underscores count as part of a word. The only other scan is Gitleaks,
using its own rules or the file named by `GITLEAKS_CONFIG`. Put any personal information you want to block in the
private list and review what you send.

`wait` prints the answer even when it is incomplete and then returns 1. An empty answer, an unfinished JSON object or
array, a refusal or a cutoff fail. Normal endings are `stop` for Chat Completions and `end_turn` for Claude.
A model can stop in mid-sentence and still say `stop`.
For an answer with a known ending, `--ends-with TEXT` checks the first answer after trimming whitespace. Include the
instruction in your prompt too. Check row counts and content separately.

For Claude, Legatus puts attached files **before** the question and marks that block for
[prompt caching](https://platform.claude.com/docs/en/build-with-claude/prompt-caching). Keep the file contents and order
the same to reuse the prefix across questions. The service decides whether it qualifies for caching.
Use `--effort` after the provider name on `start`. With no effort in the command, environment or settings, the model
chooses. Legatus sends `output_config.effort` to Claude and `reasoning_effort` to Chat Completions.

## Batches

Put one JSON object per line in a UTF-8 file. Each prompt stands alone. Use different names even ignoring case.
Names must work as Windows file names and consist of ASCII letters, digits, underscores and hyphens.

```jsonl
{"name":"oak","prompt":"What grows from an acorn?"}
{"name":"pine","prompt":"Name a tree with needles."}
```

```sh
legatus start trees --batch questions.jsonl --with orchard --model pear
legatus wait trees
```

All lines use the same provider, model and optional `--effort LEVEL`. If scanning is enabled, Legatus checks the
decoded names and prompts before contacting the service. The provider must offer
[Message Batches](https://platform.claude.com/docs/en/build-with-claude/batch-processing) or
[Files and Batch for Chat Completions](https://platform.openai.com/docs/guides/batch).

`start` returns with the batch ID once it is saved. You can close the shell or turn off the PC. Use the same task
store, provider and account for `wait` and `stop`. A submitted batch cannot take a `say` or be replaced before collection.
`stop` asks the server to cancel outstanding work. Run `wait` afterwards to collect completed answers and their usage.

`wait` prints a new folder in the task store with `oak.txt`, `pine.txt` and so on, one file per successful answer.
It names failures on standard error and returns 1 if any failed, were cancelled or had no result. A repeated `wait`
after collection reads the local record. If the download was interrupted, run `wait` again before the results expire.

## usage

`legatus usage 2026-12` reads December's local counts without contacting a provider or needing a key.
The month is UTC. A chat counts when its reply is recorded. A collected batch counts in the month the server
says it ended, or when collected if the server gives no end time. Only usage reported by the service can be counted.
The four columns count uncached input, output, cache reads and cache writes separately.

Set optional prices in US dollars per million tokens under the exact model ID. These numbers are fictional.

```toml
[providers.orchard.prices."pear"]
input = 2.0
output = 6.0
cache_read = 0.2
cache_write = 2.5
batch_input = 1.0
batch_output = 3.0
batch_cache_read = 0.1
batch_cache_write = 1.25
```

The estimate uses today's settings for the requested month. A model has a dollar amount only when every class
it used has a rate. The total includes only those models. Specify batch prices independently, including any
discounts. The estimate covers token charges at flat rates. Check your provider's bill for other fees or tiers.

## say

```sh
legatus say build-fix "The compiler was updated yesterday, look there first."
```

With Codex or an ACP agent that advertises steering, `say` waits for it to accept the words into the running turn. A refusal fails the
command. If the turn has just ended, the agent can ask for a new prompt. For other agents, Legatus sends a separate
prompt immediately. With Claude Code, it writes another user message to the open JSON stream.
Claude can process it when a foreground command returns or moves into the background.

If it has ended, it is started again, in the same conversation, and you read
`build-fix: it had ended and works again, session ...`. You don't need to know which of the two it is.

## wait

```sh
legatus wait build-fix
```

This ends when the agent does, and prints the last thing it said. Any number of shells can wait for the same agent, and if it
has ended already, you get its last words straight away, as often as you ask. If you interrupt `wait`, the agent works on.
Claude Code can answer while a background command is running. In that case `wait` stays open for its final answer.

It returns 0 only if the agent says that it has finished. If its turn ended in another way, `wait` returns 1 and tells you how,
for instance `build-fix: its turn ended: cancelled, session ...`. If you should know something else about the turn, such as a
permission that it asked for and didn't get, that is on standard error too.

## stop

```sh
legatus stop build-fix
```

This tells the agent to end its turn, waits until it has done that and written it down, and then ends everything that the agent
started. You read `build-fix: ended, session ...`, or `build-fix: no agent runs` if there was nothing to stop. The conversation
is still there, and `say` goes on with it.

An agent that doesn't react any more is ended with `legatus stop build-fix --now`, without being asked.
`read` can still show what the holder heard. `wait` tells you that it was stopped with `--now`.

An agent's window is part of the agent. If it opened an editor or a browser that wasn't running before, that ends with it, and
so does whatever you have opened from there yourself. In the same way, an agent that another agent has started with Legatus
belongs to that one and ends with it.

## What is kept of an agent

Legatus keeps three files of each task in `~/.legatus/agents`, or in the folder that the variable `LEGATUS_HOME` names. The two
places know nothing of each other's agents, so with a folder of its own, a script can use any names it likes.

`build-fix.json` says who the agent is, how its last turn ended and what its last two messages were.
Older records have only the last answer and no time for it. `build-fix.log` has every line of
the Codex or ACP conversation that went to the agent (`>`) or came from it (`<`), with the time in milliseconds since 1970. `build-fix.err` has what the
agent wrote to standard error, and what Legatus itself couldn't tell anybody. A new start under the same name begins the last
two anew. When no agent is at work on a task, you can delete its files.

For API tasks the JSON record holds the conversation, including file contents. The log records each prompt, answer,
model limits, rate waits and the server's `usage` counts when supplied. Keep these files private. Legatus reads the
API key from the environment each time a holder starts and leaves it out of records and diagnostics.
Each API session keeps its monthly counts in a separate `.usage` file that survives task name reuse.
Keep these files for the months you want to report. Counts from earlier versions can also be read from
a retained chat record and its log. Batch records hold the ID and expected names. Keep the result folder for the answers.
