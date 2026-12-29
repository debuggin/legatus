# The commands

You speak of an agent by the name of its task, which you choose when you start it. It may have letters, digits, dots, `_` and
`-`, and begins with a letter or a digit. What Legatus itself has to say about an agent is one line that begins with that name,
so whatever `wait` prints without it are the agent's own words. A command returns 0 when it did what you asked. Otherwise it
writes the reason to standard error and returns 1, or 2 when it can't tell which command you meant. `legatus help` lists them
all.

## start

```sh
legatus start build-fix --set model=large --env TMP=D:/work/tmp "Find out why the build fails." -- agy acp
```

This starts the agent in the folder you are in and gives it its first words. It comes back as soon as the agent has them, and
prints the agent's own name for the conversation:

```
build-fix: it works, session 7c1fe0f2-88a5-4a4e-9a39-0c53a8a8a2a1
```

What stands behind `--` is the command that starts the agent, with whatever it takes, just as you would type it. Between the
name and the first words you can say more, in any order:

- `--session ID` goes on with a conversation that the agent had earlier, instead of a new one.
- `--set OPTION=VALUE` sets something that the agent offers over ACP, such as its model. You can give the value or the name that
  the agent shows for it, in small or capital letters. The option's own name has to be written as the agent writes it.
  Afterwards Legatus looks at what the agent says the option is. If that isn't what you wanted, nothing is started. An option
  the agent doesn't have is a quick way to see all it offers: `--set ?=?` ends with the list.
- `--env NAME=VALUE` gives the agent a variable in its environment.

You can use `--set` and `--env` as often as you need, and both stay with the agent. Whenever it is taken up again, by whomever,
it has the same folder, options and variables. All other variables are those of the shell that takes it up. We never write those
down, because there are often keys among them. What you name with `--env` is written to the disk as it is, so never put a key
there.

As long as an agent is at work on a task, a second `start` with that name is refused. Afterwards you can use the name again. The
new agent then takes the place of the old one, whose conversation is still in the agent's own store.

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
| `kind` | `LEGATUS_ORCHARD_KIND` | `openai` for the chat completions API |
| `url` | `LEGATUS_ORCHARD_URL` | Base URL including any version prefix. Use HTTPS for remote services. |
| `key` | `LEGATUS_ORCHARD_KEY` | The file names a variable with `{ env = "ORCHARD_API_KEY" }`. The override contains the key itself. |
| `model` | `LEGATUS_ORCHARD_MODEL` | Exact model ID. At start, `--model` wins. Otherwise omit this for a single model. The selected ID stays with the conversation. |
| `scan` | `LEGATUS_ORCHARD_SCAN` | Write `true` for a third party. Use `false` only when you trust the destination with the full text. |
| `private_words` | `LEGATUS_ORCHARD_PRIVATE_WORDS` | Required for scanning. An absolute path or a path relative to the configuration file. |

The private file is UTF-8. Blank lines and lines starting with `#` are ignored. Matches ignore case. A word of letters,
digits, dots, underscores or hyphens must stand between non-alphanumeric characters or at the ends of a line. Other
phrases match anywhere. Scanning also checks for local identities, home paths, email, author lines, private addresses,
key material, sensitive environment values and secrets detected by Gitleaks. Legatus refuses sensitive files such as
`.env` and private key files before reading them. Review what you send even when scanning is on.

`wait` prints the answer even when it is incomplete and then returns 1. An empty answer, an unfinished JSON object or
array, and any finish reason other than `stop` fail. A model can stop in mid-sentence and still say `stop`.
For an answer with a known ending, `--ends-with TEXT` checks the first answer after trimming whitespace. Include the
instruction in your prompt too. Check row counts and content separately.

## say

```sh
legatus say build-fix "The compiler was updated yesterday, look there first."
```

If the agent is at work, it gets the words at once, and you read `build-fix: it has the words`. What it makes of them, and
whether it puts down what it is doing, is up to the agent.

If it has ended, it is started again, in the same conversation, and you read
`build-fix: it had ended and works again, session ...`. You don't need to know which of the two it is.

## wait

```sh
legatus wait build-fix
```

This ends when the agent does, and prints the last thing it said. Any number of shells can wait for the same agent, and if it
has ended already, you get its last words straight away, as often as you ask. If you interrupt `wait`, the agent works on.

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

An agent that doesn't react any more is ended with `legatus stop build-fix --now`, without being asked. Its last words are lost
then, and `wait` tells you that it was stopped with `--now`.

An agent's window is part of the agent. If it opened an editor or a browser that wasn't running before, that ends with it, and
so does whatever you have opened from there yourself. In the same way, an agent that another agent has started with Legatus
belongs to that one and ends with it.

## What is kept of an agent

Legatus keeps three files of each task in `~/.legatus/agents`, or in the folder that the variable `LEGATUS_HOME` names. The two
places know nothing of each other's agents, so with a folder of its own, a script can use any names it likes.

`build-fix.json` says who the agent is, how its last turn ended and what its last words were. `build-fix.log` has every line of
ACP that went to the agent (`>`) or came from it (`<`), with the time in milliseconds since 1970. `build-fix.err` has what the
agent wrote to standard error, and what Legatus itself couldn't tell anybody. A new start under the same name begins the last
two anew. When no agent is at work on a task, you can delete its files.

For API tasks the JSON record holds the conversation, including file contents. The log records each prompt, answer,
model limits, rate waits and the server's `usage` counts when supplied. Keep these files private. Legatus reads the
API key from the environment each time a holder starts and leaves it out of records and diagnostics.
