# Legatus

Legatus runs the command-line agents Codex, Claude Code and Antigravity (`agy`), and any other agent that speaks
[ACP](https://agentclientprotocol.com), the Agent Client Protocol. It also talks to chat models over HTTP through
the OpenAI Chat Completions and Anthropic Messages APIs. You use the same four commands from any shell to talk to
either kind of helper, `start`, `say`, `wait` and `stop`.

It is for you if you hand work to agents from scripts, or from another agent, and don't want to choose between waiting until
an agent has gone the whole wrong way and killing it. You can add the sentence you forgot, you get its last words when it's
done, and when you stop it, it is really over: nothing it started runs on, and the agent itself knows that its turn has ended.
If you'd rather sit in front of an agent and watch it work, use its own program or an editor that speaks ACP.

A *legatus* was an envoy of Rome, who carried words there and brought the answer back.

## Start it

**Legatus runs on Windows only.** It doesn't yet run on Linux or macOS.
You need Git and Rust 1.101 or newer. Rust in turn needs the workload *Desktop development with C++* of Visual Studio
Build Tools, for the libraries of Windows. If Cargo says that `trim-paths` is required, your Rust is too old:
`rustup update stable`.

```sh
git clone https://github.com/debuggin/legatus.git
cd legatus
cargo build --release --all-targets
target/release/legatus install
```

`install` puts the program in `~/.legatus`, and it runs from there. You can build, move or delete the folder you cloned
without it noticing. Where these pages say `legatus`, type `~/.legatus/legatus` or add `~/.legatus` to your `PATH`.
Here and below, `~` means your home folder. Write out its full path if your shell doesn't expand `~`.

## Run Codex, Claude Code or Antigravity

Install the agent you want and sign in with its own command-line program. Run the commands below in the folder
where you want it to work. For Codex and Claude Code you'll also need Node.js 22 or newer and npm. The examples
install the ACP adapters once in a folder called `adapters` beside your working folder. If you keep them elsewhere,
replace `../adapters` in both commands with the path to that folder.

### Codex

Set `CODEX_PATH` in your shell to the full path of the Codex executable (version 0.166.0 or newer).
We tried [codex-acp](https://github.com/agentclientprotocol/codex-acp) 2.18.0.

```sh
npm install --prefix ../adapters --omit=optional --ignore-scripts @agentclientprotocol/codex-acp@2.18.0
legatus start codex-sum --set model=gpt-6.3-astra --set reasoning_effort=high "What is 13 plus 8? Reply with the number only." -- node ../adapters/node_modules/@agentclientprotocol/codex-acp/dist/index.js
legatus wait codex-sum
```

### Claude Code

Set `CLAUDE_CODE_EXECUTABLE` in your shell to the full path of the Claude Code executable (version 2.1.327 or newer).
We tried [claude-agent-acp](https://github.com/agentclientprotocol/claude-agent-acp) 0.120.1.

```sh
npm install --prefix ../adapters --omit=optional --ignore-scripts @agentclientprotocol/claude-agent-acp@0.120.1
legatus start claude-sum --set model=opus --set effort=high "What is 12 plus 5? Reply with the number only." -- node ../adapters/node_modules/@agentclientprotocol/claude-agent-acp/dist/index.js
legatus wait claude-sum
```

### Antigravity

Antigravity speaks ACP itself. With `agy` on your `PATH`, you need no adapter.

```sh
legatus start agy-sum --set model=gemini-4-neon --set thought_level=medium "What is 7 plus 8? Reply with the number only." -- agy acp
legatus wait agy-sum
```

### Choose a model and effort

Leave out both `--set` options to use the agent's defaults. To see what your agent offers, replace them with
`--set "?=?"`. The command stops with a list of options and values. All three take `model`. For effort,
Codex takes `reasoning_effort`, Claude Code takes `effort` and Antigravity takes `thought_level`.

### Speak to an agent while it works

We tried all three on Windows. With Codex and Claude Code, `say` uses the adapter's steering extension to reach
a turn already in progress. With Claude Code, a prompt can finish while a background command is still running.
Legatus then closes the session and ends that command, so avoid this combination for work that depends on
background commands.

Now give an agent something to do, in the folder in which it should work. `build-fix` is a name you choose, and what stands
behind `--` is the command that starts the agent. Here that is Antigravity's:

```sh
legatus start build-fix "Why might a build fail on a warning? Answer in one sentence without tools." -- agy acp
legatus say build-fix "The compiler was updated yesterday, look there first."
legatus wait build-fix
legatus stop build-fix
```

If you have no agent at hand, or want to see Legatus work before you trust it with one, take the small agent from our tests.
It needs no account and no model. The build above has put it beside the program. It leaves a few small files named `session-...`
where it works, so start it in an empty folder, with its whole path if that is somewhere else:

```sh
legatus start trial work -- target/release/examples/test_agent
legatus say trial enough
legatus wait trial
```

Told to `work`, it starts a script and goes on until it hears `enough`. Then `wait` prints its last words, `heard enough`. If
`start` adds that the agent `ends with whoever started it`, your shell runs inside another program that lets nothing out of its
hands, and [this is what it means](docs/when-things-go-wrong.md#somebody-ends-legatus-or-the-shell-it-was-started-from).

The agent gets the environment of your shell, keys included, and Legatus writes none of that down. If a variable should stay
with the agent whenever it is taken up again, name it at the start with `--env NAME=VALUE`. **That one is written to the disk,
so never put a key there.**

[The commands](docs/commands.md) has everything they take, print and return.

## Ask a chat model

For an API, put the provider in `~/.legatus/config.toml` (or `LEGATUS_HOME/config.toml` if you set that variable).
ACP needs no configuration file. Here is a fictional provider called `orchard`.

```toml
private_words = ["Thistlewick", "Amber Orchard"]

[providers.orchard]
kind = "openai"
url = "https://orchard.example/v1"
key = { env = "ORCHARD_API_KEY" }
model = "pear"
scan = true
```

Set `ORCHARD_API_KEY` in your shell. Keep the key out of the file and command line. For third-party services, use
`scan = true` and install Gitleaks on your PATH. Put `private_words` once at the top of the file, before any provider
tables. All providers with scanning enabled use this list. A missing check or a match stops the request before it leaves your machine.

```sh
legatus start titles "Sort these titles alphabetically." --with orchard titles.txt
legatus wait titles
legatus say titles "Which titles appeared twice?"
legatus wait titles
```

`start` returns while the request runs. Use `-` in place of a file to read standard input. You can omit `model` when
the server offers just one, or choose one with `--model ID` after the provider name. Environment variables such as
`LEGATUS_ORCHARD_URL` override the [provider settings](docs/commands.md#chat-providers).

For Claude, add another table. Set the named variable in your shell and choose a model ID from the service.
Omitting the model when several are available makes `wait` list them. Use `scan = false` only for a trusted destination.

```toml
[providers.claude]
kind = "anthropic"
url = "https://api.anthropic.com/v1"
key = { env = "CLAUDE_API_KEY" }
scan = false
```

You can also send [a batch](docs/commands.md#batches) of independent questions to either API if the provider supports it.
Give each line of `questions.jsonl` a name and a prompt, for example `{"name":"spring","prompt":"Name a spring flower."}`.

```sh
legatus start flowers --batch questions.jsonl --with claude --model MODEL_ID
legatus wait flowers
legatus usage 2026-12
```

The provider works on the batch even while your PC is off. `wait` prints the folder containing the answers.
The [monthly report](docs/commands.md#usage) shows token counts and uses your configured prices to estimate cost.

## Update it, or take it out

Run `git pull` in the folder you cloned, build, and give `target/release/legatus install` again. You don't have to wait for
your agents: those that are at work go on in the version they began with, and the new one speaks to them, waits for them and
stops them just the same. If it differs from the one you had, that one stays beside it, and `~/.legatus/legatus-before install`
takes you back.

`~/.legatus/legatus uninstall` takes Legatus out again. It won't while agents are at work in it, and tells you which ones. What
it kept of your agents stays in `~/.legatus/agents` until you delete it.

## What it doesn't do

- It runs on Windows only.
- ACP agents can read files themselves. For a chat model Legatus appends text files to your message. It sends no images and runs no model tools.
- It shows no intermediate answers. Everything the agent says is in [its log](docs/commands.md#what-is-kept-of-an-agent),
  though, as it comes.
- Nobody sits in front of an agent that was started like this. What it may do is decided by its own settings, and if it asks for
  permission all the same, the answer is no. `wait` tells you what it asked for.
- It sets no limits of its own. An agent may work for days, and `wait` waits for days.

## How fast it is

Legatus should never be what you wait for. These are its own times, taken with the small test agent, which answers at once, so
that no model's time is in them. The machine was a Ryzen 9 9950X3D with Windows 11, and other work went on beside it. Each time
is the middle one of 30, with the longest beside it.

| What | Middle | Longest |
|---|---|---|
| `start`, until it is back and the agent works | 47 ms | 69 ms |
| `say`, until the agent has the words | 8 ms | 10 ms |
| `wait`, from the agent's last answer until it is back | 72 ms | 90 ms |
| `stop`, until everything has ended | 81 ms | 92 ms |

An agent at work costs you 2.3 MB of memory for Legatus's two processes, and no measurable processor time as long as it says
nothing. Fifty agents, started at the same moment, all worked after 0.4 seconds, all had a message 0.2 seconds after we sent
it, and were all stopped within 0.4 seconds. Together, their hundred processes took 116 MB.

For a very long turn we let the agent send five million updates, which made a log of 1 GB. The second half took as long as the
first, and the process that wrote the log never grew beyond 1.6 MB. What it does grow with is the length of a single message,
since it keeps the last one for you.

To see what your own machine does, run `target/release/examples/measure` after the build above. It takes about two minutes.

## Why it exists

We had agents that took one prompt on the command line and then closed the door. If you had forgotten a sentence, you could watch them do the wrong thing until they were done with it, or you could kill them. We killed them, and thought that was the end of it.

It wasn't. A killed agent never gets to write down that its turn is over, so in its own books it was still working. Then we started that agent's server for the first time, and it did what a conscientious server does: it found twenty-two of our dead still on the payroll, informed them that there had been a restart, and asked them to please resume their work.

Most of what legatus does follows from burying them properly. A stop is something you say to an agent before it is something you do to its process, which is why `stop` cancels first and ends the processes second. When there is nobody left to say it to, because the power went or somebody was quicker with the task manager, the record still says that the turn is open, and `stop` takes the conversation up once more, only to close it. And because the thing you actually wanted, back when you reached for the task manager, was to add that one sentence, there is `say`.

## Documentation

- [The commands](docs/commands.md) has what each of them takes, prints and returns, and what is kept of an agent.
- [When things go wrong](docs/when-things-go-wrong.md) goes through what can happen, what you will read then, and what to do.
- [How it works](docs/how-it-works.md) shows what runs while an agent works, and why it is built that way.

## Build and test

`cargo test` builds and tests everything against the small ACP agent and loopback chat server in `examples/`. It needs
Gitleaks on your PATH for the scan tests. It needs neither an account nor an outside service.

## Licence

Apache-2.0. The full text is in [LICENSE](LICENSE).
