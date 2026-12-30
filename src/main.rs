//! Commands for Codex, Claude Code, ACP agents and chat APIs.

mod api;
mod commands;
mod guard;
mod holder;
mod install;
mod record;
mod scan;
#[cfg_attr(windows, path = "system_windows.rs")]
#[cfg_attr(unix, path = "system_unix.rs")]
mod system;

use std::env;
use std::process::ExitCode;

use commands::Settings;

type Result<T> = std::result::Result<T, String>;

const HELP: &str = "\
legatus start TASK [--session ID] [--model ID] [--effort LEVEL] [--env NAME[=VALUE]]... WORDS -- AGENT [ARGUMENTS]
    starts codex app-server, claude or an ACP agent such as agy acp in this folder. --session resumes a conversation
    before WORDS, --client-name NAME sets the Codex or ACP client name and --set OPTION=VALUE sets an ACP option
    --env NAME=VALUE sets a variable and --env NAME removes it, also on resume. Values go on disk, so give no keys
    --on-turn ARG (repeat for each word of a command) appends start|end TASK SESSION. A failed start withholds the prompt
legatus reap
    runs outstanding end callbacks of agents that have gone
legatus start TASK WORDS --with PROVIDER [--model ID] [--effort LEVEL] [--ends-with TEXT] [FILE ...]
    asks a chat model from config.toml, appending the contents of each file (- reads standard input)
legatus start TASK --batch FILE.jsonl --with PROVIDER [--model ID] [--effort LEVEL]
    submits named prompts together. wait collects the answers into files and stop asks the provider to cancel
legatus read TASK
    shows the last two messages, even while the agent works, and how long it has been silent
legatus say TASK WORDS [--files FILE ...]
    says something to it, also while it works; one that has ended is taken up again in its conversation and folder
legatus wait TASK
    ends when the agent has ended its turn, with its last words
legatus stop TASK [--now]
    cancels the turn, then ends all that the agent started; with --now without asking the agent
legatus usage YYYY-MM
    shows UTC token counts by provider and model, with cost where prices are configured
legatus install
    puts this program into the folder .legatus in your home, also while agents work
legatus uninstall
    takes it out of there again, and leaves what was kept of your agents
legatus --version
    shows the version of Legatus
legatus help

LEGATUS_HOME names the folder where all of them find an agent again; without it that is .legatus/agents in your home.";

fn main() -> ExitCode {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let done = match arguments[..] {
        ["hold"] => return holder::hold(),
        ["guard"] => return guard::guard(),
        ["reap"] => guard::reap(),
        ["help"] => commands::print(HELP),
        ["--version"] => commands::print(concat!("legatus ", env!("CARGO_PKG_VERSION"))),
        ["start", task, ref rest @ ..] => {
            let mut settings = Settings::default();
            // With --with, the words before the provider are literal even if they look like agent flags.
            match rest.iter().position(|word| *word == "--") {
                Some(at) => {
                    let (mut words, agent) = (&rest[..at], &rest[at + 1..]);
                    loop {
                        words = match words {
                            ["--on-turn", arg, more @ ..] if !arg.is_empty() => {
                                settings.on_turn.push((*arg).into());
                                more
                            }
                            ["--client-name", name, more @ ..] if !name.trim().is_empty() && !name.starts_with("--") => {
                                settings.client_name = Some(*name);
                                more
                            }
                            [flag @ ("--model" | "--effort"), value, more @ ..] if !value.trim().is_empty() && !value.starts_with("--") => {
                                settings.options.push((flag[2..].into(), (*value).into()));
                                more
                            }
                            ["--session", id, more @ ..] => {
                                settings.session = Some(*id);
                                more
                            }
                            ["--env", pair, more @ ..] if !pair.is_empty() && !pair.starts_with('=') && !pair.starts_with("--") => {
                                let (name, value) = pair.split_once('=').map_or((*pair, None), |(name, value)| (name, Some(value.into())));
                                settings.environment.push((name.into(), value));
                                more
                            }
                            ["--set", pair, more @ ..] => {
                                let Some((name, value)) = pair.split_once('=').filter(|(name, _)| !name.is_empty()) else {
                                    return misused();
                                };
                                settings.options.push((name.to_owned(), value.to_owned()));
                                more
                            }
                            [flag, ..] if flag.starts_with("--") => return misused(),
                            _ => break,
                        }
                    }
                    if words.is_empty() || agent.is_empty() {
                        return misused();
                    }
                    commands::start(task, settings, &words.join(" "), agent)
                }
                None => {
                    let Some(at) = rest.iter().position(|word| *word == "--with") else { return misused() };
                    let Some((provider, mut files)) = rest[at + 1..].split_first() else { return misused() };
                    if at == 0 {
                        return misused();
                    }
                    let mut chat = api::Chat::new(provider);
                    loop {
                        files = match files {
                            ["--model", model, more @ ..] if !model.trim().is_empty() && !model.starts_with("--") => {
                                chat.model = Some((*model).into());
                                more
                            }
                            ["--effort", effort, more @ ..] if !effort.trim().is_empty() && !effort.starts_with("--") => {
                                chat.effort = Some((*effort).into());
                                more
                            }
                            ["--ends-with", end, more @ ..] if !end.is_empty() => {
                                chat.ending = Some((*end).into());
                                more
                            }
                            [flag, ..] if flag.starts_with("--") => return misused(),
                            _ => break,
                        };
                    }
                    if rest[0] == "--batch" {
                        if at != 2 || !files.is_empty() || chat.ending.is_some() {
                            return misused();
                        }
                        chat.batch = Some(Default::default());
                        settings.chat = Some(chat);
                        commands::start(task, settings, rest[1], &[])
                    } else {
                        api::files(files).and_then(|files| {
                            settings.files = files;
                            settings.chat = Some(chat);
                            commands::start(task, settings, &rest[..at].join(" "), &[])
                        })
                    }
                }
            }
        }
        ["read", task] => commands::read(task),
        ["say", task, ref words @ ..] if !words.is_empty() => commands::say(task, words),
        ["wait", task] => commands::wait(task),
        ["usage", month] => api::usage::show(month),
        ["stop", task] => commands::stop(task, false),
        ["stop", task, "--now"] => commands::stop(task, true),
        ["install"] => install::install(),
        ["uninstall"] => install::uninstall(),
        _ => return misused(),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("{why}");
            ExitCode::FAILURE
        }
    }
}

fn misused() -> ExitCode {
    eprintln!("{HELP}");
    ExitCode::from(2)
}
