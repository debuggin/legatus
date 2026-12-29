# Legatus

Legatus is an envoy between you and a coding agent. It starts an agent that speaks [ACP](https://agentclientprotocol.com), the
Agent Client Protocol, and lets you talk to it from any shell while it works, with four short commands: `start`, `say`, `wait`
and `stop`.

It is for you if you hand work to agents from scripts, or from another agent, and don't want to choose between waiting until
an agent has gone the whole wrong way and killing it. You can add the sentence you forgot, you get its last words when it's
done, and when you stop it, it is really over: nothing it started runs on, and the agent itself knows that its turn has ended.
If you'd rather sit in front of an agent and watch it work, use its own program or an editor that speaks ACP.

A *legatus* was an envoy of Rome, who carried words there and brought the answer back.

## Start it

You need Windows, Git and Rust 1.101 or newer. Rust in turn needs the workload *Desktop development with C++* of Visual Studio
Build Tools, for the libraries of Windows. If Cargo says that `trim-paths` is required, your Rust is too old:
`rustup update stable`.

```sh
git clone https://github.com/debuggin/legatus.git
cd legatus
cargo build --release --all-targets
target/release/legatus install
```

`install` puts the program into the folder `.legatus` in your home, and it runs from there. You can build, move or delete the
folder you cloned without it noticing. Where these pages say `legatus`, type `~/.legatus/legatus`, or add that folder to your
`PATH`. In the Command Prompt it is `%USERPROFILE%\.legatus\legatus`.

Now give an agent something to do, in the folder in which it should work. `build-fix` is a name you choose, and what stands
behind `--` is the command that starts the agent. Here that is Antigravity's:

```sh
legatus start build-fix "Find out why the build fails and repair it." -- agy acp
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

## Update it, or take it out

Run `git pull` in the folder you cloned, build, and give `target/release/legatus install` again. You don't have to wait for
your agents: those that are at work go on in the version they began with, and the new one speaks to them, waits for them and
stops them just the same. If it differs from the one you had, that one stays beside it, and `~/.legatus/legatus-before install`
takes you back.

`~/.legatus/legatus uninstall` takes Legatus out again. It won't while agents are at work in it, and tells you which ones. What
it kept of your agents stays in `~/.legatus/agents` until you delete it.

## What it doesn't do

- It runs on Windows only.
- You and the agent exchange text, no pictures or files. The agent can read files itself, so tell it where they are.
- It shows nothing while the agent works. Everything the agent says is in [its log](docs/commands.md#what-is-kept-of-an-agent),
  though, as it comes.
- Nobody sits in front of an agent that was started like this. What it may do is decided by its own settings, and if it asks for
  permission all the same, the answer is no. `wait` tells you what it asked for.
- It sets no limits of its own. An agent may work for days, and `wait` waits for days.

We built it for Antigravity, and that is the only agent we have used it with so far. It says nothing to an agent that isn't in
ACP, so others that speak it should work as well, but we haven't tried them.

## How fast it is

Legatus should never be what you wait for. These are its own times, taken with the small test agent, which answers at once, so
that no model's time is in them. The machine was a Ryzen 9 9950X3D with Windows 11, and other work went on beside it. Each time
is the middle one of 30, with the longest beside it.

| What | Middle | Longest |
|---|---|---|
| `start`, until it is back and the agent works | 36 ms | 132 ms |
| `say`, until the agent has the words | 5 ms | 6 ms |
| `wait`, from the agent's last answer until it is back | 36 ms | 223 ms |
| `stop`, until everything has ended | 42 ms | 273 ms |

An agent at work costs you 2.3 MB of memory for Legatus's two processes, and no measurable processor time as long as it says
nothing. Fifty agents, started at the same moment, all worked after 0.3 seconds, all had a message 0.14 seconds after we sent
it, and were all stopped within 0.3 seconds. Together, their hundred processes took 117 MB.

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

`cargo test` builds and tests everything, against the small agent in `examples/`. It starts and ends a lot of processes in a
few seconds, all of them in `target`, and needs neither an account nor a model.

## Licence

Apache-2.0. The full text is in [LICENSE](LICENSE).
