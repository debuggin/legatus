# When things go wrong

Most of what can go wrong with an agent isn't dramatic, as long as somebody tells you about it. This page goes through it by
what you see.

## The agent doesn't start

`start` returns 1 and says why. The program may not be there (`program not found`). It may not be signed in, which you can only
do with the agent's own program, because Legatus never signs in for you. Or it doesn't speak the expected protocol with the arguments you gave it.
Then its log has what it said instead.

For Codex, run `codex --version` in the same shell and check that you gave `-- codex app-server` after the prompt.
If Codex reports a different model or effort, check the choices in its CLI or omit `--model` and `--effort` to use its defaults.

For Claude Code, check that `node` is on your `PATH` and the adapter path is right for the folder where you
ran `start`. Check that `CLAUDE_CODE_EXECUTABLE` points to the agent itself. For Antigravity,
check that you gave `agy` the `acp` argument. See the [three working examples](../README.md#run-codex-claude-code-or-antigravity).

If `start` doesn't come back at all, the agent hasn't answered yet. Some take a while the first time. If you don't want to wait
any longer, `legatus stop` from another shell ends it.

## A chat model doesn't answer

Check `start` for configuration errors and `wait` for a failed scan, a server refusal or an incomplete answer.
Scan line numbers count from the beginning of the outgoing conversation, including earlier answers. If a check
finds private information, keep that material local. For an unavailable check, verify `private_words` at the top of `config.toml` and run
`gitleaks version` in the same shell. A rate refusal appears on standard error while the request waits. Use
`stop` to abandon it. Other refusals end the turn and are reported by `wait`.

If Claude reports no usable `max_tokens`, check that the provider's models endpoint supplies a maximum for that ID.
If the model rejects an effort level, check the provider settings and environment as well as the command.

## A batch has missing answers

Check the names on standard error and keep the answers in the folder printed by `wait`. A stopped batch can have
both completed and cancelled requests. If the network failed during collection, repeat `wait`. Starting a new
batch submits new billable requests. If submission itself lost the connection before returning an ID, check
the provider's console before submitting again.

## The agent ends in the middle

`wait` tells you that `the agent ended before its turn did`, with the exit code, and its file ending in `.err` may say more.
What the agent had started has ended with it. The conversation is still there. `say` goes on with it, and a simple "go on" is
often enough.

## Somebody ends Legatus, or the shell it was started from

Your agents don't belong to the shell in which you typed `start`, and you can close it. The one exception is a shell that runs
inside another program that lets nothing out of its hands, as some agents and build servers do. `start` warns you:
`it ends with whoever started it, whose Windows job lets nothing go`.

If somebody ends the Legatus process that holds an agent, everything the agent has started ends with it. The turn it was in is
closed too, so that the agent doesn't take it up again on its own some day. `wait` says that it isn't known how the turn ended,
and `say` goes on with the conversation.

## The power goes, or the machine sleeps

Sleep does no harm. Everything stands still and goes on afterwards, and if the agent has lost its connection by then, that is
between it and its maker.

After a restart, nothing runs any more, but the agents that were at work still have an open turn in their own books. The next
`say`, `wait` or `stop` for such a task closes it, and the next `start` of any agent closes them all in the background.
`read` leaves it alone and shows only the messages saved before power was lost. You don't have to
remember which they were.

## The disk is full

The agent works on, as far as it can itself. The log then has gaps, and `wait` tells you so. If there is no room for the last
words either, `wait` returns 1 and says that `how its turn ended is not known`. Make room, and ask the agent for its last words
again with `say`.

## The agent doesn't react to a stop

`stop` waits until the agent has ended its turn, however long that takes. `stop --now` in another shell doesn't. It ends
the agent and all it has started, and leaves it to a new one to close the turn, in the background.
