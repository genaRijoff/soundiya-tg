//! The bot's log is what it prints: run.sh appends both its outputs to /tmp/soundiya-tg.log.
//! While the bot runs (`soundiya-tg run`), every line starts with the date and time it was
//! written, in the owner's time zone, so the panel's «Логи» can tell when; commands run by hand
//! (`gemini add`, `check`) print as they always did. `eprintln!` and `println!` are this
//! module's (main.rs), for the whole crate.
use std::{
    fmt,
    sync::atomic::{AtomicBool, Ordering},
};

static STAMPED: AtomicBool = AtomicBool::new(false);

/// From now on, lines start with the time.
pub fn stamp_lines() {
    STAMPED.store(true, Ordering::Relaxed);
}

pub fn err(args: fmt::Arguments) {
    match stamp() {
        Some(at) => std::eprintln!("{at} {args}"),
        None => std::eprintln!("{args}"),
    }
}

pub fn out(args: fmt::Arguments) {
    match stamp() {
        Some(at) => std::println!("{at} {args}"),
        None => std::println!("{args}"),
    }
}

fn stamp() -> Option<String> {
    use crate::ask::clock;
    STAMPED
        .load(Ordering::Relaxed)
        .then(|| clock::stamp(clock::now(), clock::local_offset()))
}
