# Legatus

[![Windows x64 tests on main](https://github.com/debuggin/legatus/actions/workflows/windows.yml/badge.svg?branch=main)](https://github.com/debuggin/legatus/actions/workflows/windows.yml)
[![Linux x64 tests on main](https://github.com/debuggin/legatus/actions/workflows/linux-x64.yml/badge.svg?branch=main)](https://github.com/debuggin/legatus/actions/workflows/linux-x64.yml)
[![Linux arm64 tests on main](https://github.com/debuggin/legatus/actions/workflows/linux-arm64.yml/badge.svg?branch=main)](https://github.com/debuggin/legatus/actions/workflows/linux-arm64.yml)
[![macOS Intel tests on main](https://github.com/debuggin/legatus/actions/workflows/macos.yml/badge.svg?branch=main)](https://github.com/debuggin/legatus/actions/workflows/macos.yml)
[![Release and its tests](https://github.com/debuggin/legatus/actions/workflows/release.yml/badge.svg?event=push)](https://github.com/debuggin/legatus/actions/workflows/release.yml)
[![Latest version](https://img.shields.io/github/v/release/debuggin/legatus)](https://github.com/debuggin/legatus/releases/latest)
[![Apache 2.0 licence](https://img.shields.io/github/license/debuggin/legatus)](LICENSE)

Legatus talks directly to Codex through its app-server, to Claude Code through its JSON stream and to Antigravity
and other [ACP](https://agentclientprotocol.com) agents through the Agent Client Protocol. It talks to chat models over HTTP through
the OpenAI Chat Completions and Anthropic Messages APIs. From any shell, you can use `start`, `read`, `say`, `wait` and
`stop` with both agents and chat models.

```sh
legatus start build-fix "Find out why the build fails and repair it." -- agy acp
legatus read build-fix
legatus say build-fix "The compiler was updated yesterday, look there first."
legatus read build-fix
legatus wait build-fix
```

Each [`read`](docs/commands.md#read) comes back at once with the last two messages, including one still being written.
For example, while the tests run you might see

```
I found a flag the new compiler refuses.
I removed it and started the tests.
build-fix: at work, 2 minutes without a message
```

It is for you if you hand work to agents from scripts, or from another agent, and don't want to choose between waiting until
an agent has gone the whole wrong way and killing it. You can add the sentence you forgot, you get its last words when it's
done, and when you stop it, it is really over: nothing it started runs on, and the agent itself knows that its turn has ended.
If you'd rather sit in front of an agent and watch it work, use its own program or an editor that speaks ACP.

A *legatus* was an envoy of Rome, who carried words there and brought the answer back.

## Start it

### Install from a release

Find your system and processor in the [release files](https://github.com/debuggin/legatus/releases/latest).
Compare the SHA-256 hash of the download with its entry in `SHA256SUMS`.
Extract the archive, open a shell in the extracted folder and run the install command below.
If the release has no archive for your platform, [build from source](#build-from-source).

| System | Archive ending | Install |
|---|---|---|
| Windows x64 | `-windows-x64.zip` | `./legatus.exe install` |
| Linux x64 | `-linux-x64.tar.gz` | `./legatus install` |
| Linux arm64 | `-linux-arm64.tar.gz` | `./legatus install` |
| macOS Intel | `-macos-x64.tar.gz` | `./legatus install` |

On a Mac with Apple silicon, [build Legatus from source](#build-from-source); we don't test it there.

Linux releases are built on Ubuntu 24.04 with OpenSSL 3. Legatus uses `/proc` and
process file descriptors (Linux 5.3 or later). On Linux and macOS, `uname -m`
reports `x86_64` for x64 and `aarch64` or `arm64` for arm64.

### Build from source

You need Git and Rust 1.101 or newer. If Cargo says that `trim-paths` is required, run `rustup update stable`.

| System | Build prerequisites |
|---|---|
| Windows | Visual Studio Build Tools with *Desktop development with C++* |
| Linux | A C toolchain, pkg-config and the OpenSSL development package (`libssl-dev` on Ubuntu) |
| macOS | Xcode Command Line Tools |

```sh
git clone https://github.com/debuggin/legatus.git
cd legatus
cargo build --locked --release --all-targets
target/release/legatus install
```

### Run the installed program

`install` puts the program in `~/.legatus`, and it runs from there. You can move or delete the folder you cloned
or extracted. Where these pages say `legatus`, type `~/.legatus/legatus` or add `~/.legatus` to your `PATH`.
Here and below, `~` means your home folder. Write out its full path if your shell doesn't expand `~`.
Run `legatus --version` to check which version you installed.

## Run Codex, Claude Code or Antigravity

Install the agent you want and sign in with its own command-line program. These commands use the same quoting
in PowerShell, Bash and Zsh. Run them in the folder where you want the agent to work.

Put Legatus and the agent on your `PATH`. You can also give the full path to the agent after `--`.

### Codex

With `codex` on your `PATH` and signed in, there's nothing else to install. We tried Codex CLI 0.180.0.

```sh
legatus start codex-sum --model gpt-6.3-astra --effort high "What is 13 plus 8? Reply with the number only." -- codex app-server
legatus wait codex-sum
```

### Claude Code

Put `claude` on your `PATH`. Legatus starts it with streaming JSON on standard input and output.
We tried Claude Code 2.1.358.

```sh
legatus start claude-sum --model opus --effort high "What is 12 plus 5? Reply with the number only." -- claude
legatus wait claude-sum
```

### Antigravity

Antigravity speaks ACP itself. Put `agy` on your `PATH`.

```sh
legatus start agy-sum --model gemini-4-neon --effort medium "What is 7 plus 8? Reply with the number only." -- agy acp
legatus wait agy-sum
```

### Choose a model and effort

Use `--model` and `--effort` with all three agents. Omit either to use the agent's default for it.
For Codex, choose a model ID and effort level available in your Codex CLI. For an ACP agent,
`--set "?=?"` stops the command with a list of the options and values the agent offers.

### Speak to an agent while it works

We tried all three on Windows. With Codex, `say` sends your words straight to the running turn, even while
a command is running. With Claude Code, `say` writes to the same process. Claude may read your message
when a foreground command ends or moves into the background. Legatus keeps listening while Claude reports
background work and waits for the answer after it finishes.

You choose the task name (`build-fix` above). You can `read` again from another shell or use
`legatus stop build-fix` to end the turn.

### Try it without an account

If you have no agent at hand, or want to see Legatus work before you trust it with one, take the small agent from our tests.
It needs no account and no model. [Build from source](#build-from-source) to get it. It leaves a few small files named `session-...`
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
with the agent whenever it is taken up again, name it at the start with `--env NAME=VALUE`. Use `--env NAME`
to keep a variable out of the agent's environment. **An explicit value is written to disk,
so never put a key there.**

[The commands](docs/commands.md) has everything they take, print and return.

## Ask a chat model

For an API, put the provider in `~/.legatus/config.toml` (or `LEGATUS_HOME/config.toml` if you set that variable).
Command-line agents need no Legatus configuration file. Here is a fictional provider called `orchard`.

```toml
private_words = ["Thistlewick", "Amber Orchard"]

[providers.orchard]
kind = "openai"
url = "https://orchard.example/v1"
key = { env = "ORCHARD_API_KEY" }
scan = true
```

Set `ORCHARD_API_KEY` in your shell. Keep the key out of the file and command line. For third-party services, use
`scan = true` and install Gitleaks on your PATH. Put `private_words` once at the top of the file, before any provider
tables. All providers with scanning enabled use this list. A missing check or a match stops the request before it leaves your machine.

```sh
legatus start titles "Sort these titles alphabetically." --with orchard --model pear titles.txt
legatus wait titles
legatus say titles "Which titles appeared twice?"
legatus wait titles
```

`start` returns while the request runs. Use `-` in place of a file to read standard input. Choose the model and
optional reasoning effort after the provider name with `--model ID` and `--effort LEVEL`.
You can omit `--model` when the server offers just one. Environment variables such as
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

To update, [install the new release](#install-from-a-release). If you built from source, run `git pull` in the folder
you cloned, build, and give `target/release/legatus install` again. You don't have to wait for
your agents: those that are at work go on in the version they began with, and the new one speaks to them, waits for them and
stops them just the same. If it differs from the one you had, that one stays beside it, and `~/.legatus/legatus-before install`
takes you back.

`~/.legatus/legatus uninstall` takes Legatus out again. It won't while agents are at work in it, and tells you which ones. What
it kept of your agents stays in `~/.legatus/agents` until you delete it.

## What it doesn't do

- Command-line agents can read files themselves. For a chat model Legatus appends text files to your message. It sends no images and runs no model tools.
- `wait` shows no intermediate answers. Use `read` to see what the agent has said so far.
  The [log](docs/commands.md#what-is-kept-of-an-agent) keeps the conversation.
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
first. The holder now keeps the last two messages for `read`. Their length determines how much space it needs for them.

In a separate run, 30 calls to `read` while the log grew past 1 GB took a median of 21 ms each, including process startup.
After the turn ended with a 1.16 GB log, the median of 30 calls was 16 ms. Neither case requires reading the log.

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

Run `cargo build --locked --all-targets` followed by `cargo test --locked --all-targets`.
The suite exercises the Rust stand-ins for Codex, Claude Code and ACP agents in `examples/` and a loopback chat server. It needs
Gitleaks on your PATH for the scan tests. It needs neither an account nor an outside service.

The workflows for [Windows x64](https://github.com/debuggin/legatus/actions/workflows/windows.yml),
[Linux x64](https://github.com/debuggin/legatus/actions/workflows/linux-x64.yml),
[Linux arm64](https://github.com/debuggin/legatus/actions/workflows/linux-arm64.yml) and
[macOS on Intel](https://github.com/debuggin/legatus/actions/workflows/macos.yml) run the suite on each push
to `main`. A fresh machine for each platform installs the archive, runs the installed program and removes it.
Check the runs for your commit for native results.

## Licence

Apache-2.0. The full text is in [LICENSE](LICENSE).
