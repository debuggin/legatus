//! Commands for Codex, ACP agents and chat APIs.

mod api;
mod commands;
mod guard;
mod holder;
mod install;
mod record;
mod scan;
mod system_windows;

use std::env;
use std::process::ExitCode;

use commands::Settings;

type Result<T> = std::result::Result<T, String>;

const HELP: &str = "\
legatus start TASK [--client-name NAME] [--session ID] [--model ID] [--effort LEVEL] [--env NAME=VALUE]... WORDS -- codex app-server
    starts Codex directly, using its own settings unless overridden. say steers a running turn
legatus start TASK [--client-name NAME] [--session ID] [--model ID] [--effort LEVEL] [--set OPTION=VALUE]... [--env NAME=VALUE]... WORDS -- AGENT [ARGUMENTS]
    --client-name sets the name sent to the agent at initialization
    starts the agent in this folder and gives it its first words, with --session in a conversation it had before, with --set after
    setting an option that it offers over ACP, such as model, to a value or to the name that it shows for one, and with --env in an
    environment that has this variable whenever the agent is taken up again; it is kept in a file, so name no key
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
legatus help

LEGATUS_HOME names the folder where all of them find an agent again; without it that is .legatus/agents in your home.";

fn main() -> ExitCode {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let done = match arguments[..] {
        ["hold"] => return holder::hold(),
        ["guard"] => return guard::guard(),
        ["help"] => commands::print(HELP),
        ["start", task, ref rest @ ..] => {
            let mut settings = Settings::default();
            // With --with, the words before the provider are literal even if they look like agent flags.
            match rest.iter().position(|word| *word == "--") {
                Some(at) => {
                    let (mut words, agent) = (&rest[..at], &rest[at + 1..]);
                    loop {
                        words = match words {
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
                            [which @ ("--set" | "--env"), pair, more @ ..] => {
                                let Some((name, value)) = pair.split_once('=').filter(|(name, _)| !name.is_empty()) else {
                                    return misused();
                                };
                                let all = if *which == "--set" { &mut settings.options } else { &mut settings.environment };
                                all.push((name.to_owned(), value.to_owned()));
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
                            ["--model", model, more @ ..] => {
                                chat.model = Some((*model).into());
                                more
                            }
                            ["--effort", effort, more @ ..] if !effort.is_empty() => {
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
