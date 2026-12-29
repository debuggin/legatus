# legatus

Legatus is an envoy between you and a coding agent. It starts an agent that speaks [ACP](https://agentclientprotocol.com), the Agent Client Protocol, and lets you talk to it with four short commands, from any shell, while it works. It runs on Windows.

```
cargo build --release

legatus start build-fix --set mode=accept-edits "Find out why the build fails and repair it." -- agy acp
legatus say build-fix "The compiler was updated yesterday, look there first."
legatus wait build-fix
legatus stop build-fix
```

`build-fix` is a name you choose; the other commands find the agent by it. What stands behind `--` is the command that starts the agent, with whatever settings it takes. The agent works in the folder in which you call `start`.

- **start** comes back as soon as the agent has its first words. With `--session ID` before the words it goes on with a conversation the agent had earlier. With `--set OPTION=VALUE`, as often as you need it, it first sets an option that the agent offers over ACP, such as its model, and looks at what the agent says afterwards: if that isn't what you asked for, nothing is started. The agent gets the same options whenever it is taken up again. What an agent offers stands in the log, in its answer to `session/new`.
- **say** reaches the agent while it works. When it has ended, it is started again in the same conversation and folder, with these words and the environment of the shell you say them in.
- **wait** ends with the agent's turn and prints the last thing it said. Any number of shells may wait. It succeeds when the agent says that it finished, and otherwise names the reason.
- **stop** cancels the turn, waits until the agent has said that it is over, and then ends everything the agent started. An agent that no longer answers is ended with `stop build-fix --now`.

`LEGATUS_HOME` names the folder where legatus keeps what it knows of each agent, `legatus` in your local application data when it isn't set. There, `build-fix.json` says who the agent is and how its last turn ended, `build-fix.log` holds every line of ACP with its time, and `build-fix.err` is what the agent wrote to standard error.

Nobody sits in front of an agent started like this, so what it may do is decided by its own settings. If it asks for permission all the same, the answer is no, and `wait` tells you what it asked for.

## How it works

An agent that speaks ACP does so over its standard input and output, and somebody has to hold those open. That is the holder, a second legatus that `start` leaves behind, one for each agent. The commands join it on a named pipe that only your user on this machine can open.

The holder puts itself in a Windows job before it starts the agent, and holds the only handle to it. So whatever the agent starts belongs to the job, and when the holder ends, for whatever reason, Windows ends the rest. The holder lives for one turn: when the agent says that it is done, the last words are written down, the conversation is closed, the agent gets the time it needs to end by itself, and nothing stays in memory until you have something to say again.

Programs from the Microsoft Store leave any job when they start, the Store's PowerShell among them. The holder finds what they started by asking who started whom, before it tells the agent to end. Only when the holder itself is killed is there nobody left to ask, and such a program runs on.

It outlives the shell that called `start`, unless that shell runs in a job that lets nothing go; `start` tells you when that is so.

`cargo test` runs all of this against a small agent of its own in `examples/`, so it needs neither an account nor a model.

## Why it exists

We had agents that took one prompt on the command line and then closed the door. If you had forgotten a sentence, you could watch them do the wrong thing until they were done with it, or you could kill them. We killed them, and thought that was the end of it.

It wasn't. A killed agent never gets to write down that its turn is over, so in its own books it was still working. Then we started that agent's server for the first time, and it did what a conscientious server does: it found twenty-two of our dead still on the payroll, informed them that there had been a restart, and asked them to please resume their work.

Most of what legatus does follows from burying them properly. A stop is something you say to an agent before it is something you do to its process, which is why `stop` cancels first and ends the processes second. When there is nobody left to say it to, because the power went or somebody was quicker with the task manager, the record still says that the turn is open, and `stop` takes the conversation up once more, only to close it. And because the thing you actually wanted, back when you reached for the task manager, was to add that one sentence, there is `say`.
