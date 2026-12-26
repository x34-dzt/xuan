//! Clean terminal output: each sentence prints once, in spoken order, when its translation
//! is done. A summary (latency, tokens) prints when the session stops.

use std::{
    collections::{BTreeMap, HashMap},
    io::Write,
    sync::Arc,
};
use tokio::sync::broadcast::{Receiver, error::RecvError};
use xuan::event::Event;

const DIM: &str = "\x1b[2m";
const BOLD: &str = "\x1b[1m";
const CYAN: &str = "\x1b[36m";
const RED: &str = "\x1b[31m";
const YELLOW: &str = "\x1b[33m";
const RESET: &str = "\x1b[0m";

#[derive(Default)]
struct Line {
    zh: Arc<str>,
    speaker: Option<Arc<str>>,
    /// English, first-word ms, total ms, provider.
    done: Option<(Arc<str>, u32, u32, Arc<str>)>,
}

#[derive(Default)]
struct Stats {
    lines: u32,
    by_provider: HashMap<Arc<str>, u32>,
    first_token_ms: Vec<u32>,
    prompt_tokens: u64,
    completion_tokens: u64,
    draft_requests: u32,
    draft_first_token_ms: Vec<u32>,
    draft_prompt_tokens: u64,
    draft_completion_tokens: u64,
}

pub async fn run(mut events: Receiver<Event>) {
    let mut shown_warnings: Vec<String> = Vec::new();
    let mut pending: BTreeMap<u64, Line> = BTreeMap::new();
    let mut next = 0;
    let mut stats = Stats::default();
    loop {
        let event = match events.recv().await {
            Ok(e) => e,
            // Fell behind and missed events: don't wait forever for a line that may never
            // complete here; skip ahead to the oldest one we still know about.
            Err(RecvError::Lagged(_)) => {
                next = pending.keys().next().copied().unwrap_or(next).max(next);
                flush(&mut pending, &mut next);
                continue;
            }
            Err(RecvError::Closed) => return,
        };
        match event {
            Event::Status { running, detail } => {
                if running && detail.as_ref() != "listening" && !detail.starts_with("Paused for ") {
                    pending.clear();
                    next = 0;
                    stats = Stats::default();
                }
                println!("{DIM}● {detail}{RESET}");
                if !running && stats.lines > 0 {
                    print_summary(&stats);
                }
            }
            Event::Committed { id, zh } => {
                pending.insert(id, Line { zh, ..Line::default() });
            }
            Event::Speaker { id, speaker } => {
                if let Some(line) = pending.get_mut(&id) {
                    line.speaker = Some(speaker);
                }
            }
            Event::Translated { id, en, first_token_ms, total_ms, prompt_tokens, completion_tokens, provider } => {
                stats.lines += 1;
                *stats.by_provider.entry(provider.clone()).or_default() += 1;
                if first_token_ms > 0 {
                    stats.first_token_ms.push(first_token_ms);
                }
                stats.prompt_tokens += u64::from(prompt_tokens);
                stats.completion_tokens += u64::from(completion_tokens);
                if let Some(line) = pending.get_mut(&id) {
                    line.done = Some((en, first_token_ms, total_ms, provider));
                }
                flush(&mut pending, &mut next);
            }
            // Only the final draft event of a request carries token counts.
            Event::Draft { prompt_tokens, completion_tokens, first_token_ms, .. } if prompt_tokens > 0 => {
                stats.draft_requests += 1;
                stats.draft_first_token_ms.push(first_token_ms);
                stats.draft_prompt_tokens += u64::from(prompt_tokens);
                stats.draft_completion_tokens += u64::from(completion_tokens);
            }
            Event::Error { message } => eprintln!("{RED}✖ {message}{RESET}"),
            Event::Health(health) => {
                let now: Vec<String> = health.warnings.into_iter().map(|w| w.text).collect();
                for text in now.iter().filter(|t| !shown_warnings.contains(t)) {
                    eprintln!("{YELLOW}⚠ {text}{RESET}");
                }
                shown_warnings = now;
            }
            Event::Engine { .. } | Event::Draft { .. } | Event::Partial { .. } | Event::Delta { .. } => {}
        }
    }
}

fn flush(pending: &mut BTreeMap<u64, Line>, next: &mut u64) {
    while pending.get(next).is_some_and(|l| l.done.is_some()) {
        if let Some(line) = pending.remove(next) {
            print_line(&line);
        }
        *next += 1;
    }
}

fn print_line(line: &Line) {
    let Some((en, first, total, provider)) = &line.done else { return };
    let speaker = line.speaker.as_deref().map(speaker_label).unwrap_or_default();
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{CYAN}{speaker:<4}{RESET}{DIM}{}{RESET}", line.zh);
    let _ = writeln!(out, "    {BOLD}{en}{RESET}  {DIM}{first} ms / {total} ms · {provider}{RESET}\n");
}

fn percentile(values: &[u32], p: f64) -> u32 {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    sorted.get(((sorted.len() as f64 - 1.0) * p).round() as usize).copied().unwrap_or(0)
}

fn print_summary(s: &Stats) {
    let (ms, dms) = (&s.first_token_ms, &s.draft_first_token_ms);
    let mut by_provider: Vec<_> = s.by_provider.iter().map(|(p, n)| format!("{n} {p}")).collect();
    by_provider.sort();
    println!(
        "{DIM}── {} lines ({}) · first word p50 {} ms, p90 {} ms, max {} ms\n\
         ── finals: {} prompt + {} completion tokens\n\
         ── drafts: {} requests (first word p50 {} ms), {} prompt + {} completion tokens{RESET}",
        s.lines,
        by_provider.join(", "),
        percentile(ms, 0.5),
        percentile(ms, 0.9),
        percentile(ms, 1.0),
        s.prompt_tokens,
        s.completion_tokens,
        s.draft_requests,
        percentile(dms, 0.5),
        s.draft_prompt_tokens,
        s.draft_completion_tokens,
    );
}

/// "speaker_0" → "S1"
fn speaker_label(id: &str) -> String {
    id.rsplit('_')
        .next()
        .and_then(|n| n.parse::<u32>().ok())
        .map_or_else(|| id.to_owned(), |n| format!("S{}", n + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speaker_labels_are_one_based() {
        assert_eq!(speaker_label("speaker_0"), "S1");
        assert_eq!(speaker_label("speaker_1"), "S2");
        assert_eq!(speaker_label("narrator"), "narrator");
    }

    #[test]
    fn flush_prints_in_order_and_waits_for_gaps() {
        let done = |s: &str| Line { zh: s.into(), speaker: None, done: Some((s.into(), 1, 2, "test".into())) };
        let mut pending = BTreeMap::from([(1, done("b")), (2, done("c"))]);
        let mut next = 0;
        flush(&mut pending, &mut next);
        assert_eq!(next, 0, "line 0 isn't done yet, so nothing prints");
        pending.insert(0, done("a"));
        flush(&mut pending, &mut next);
        assert_eq!(next, 3);
        assert!(pending.is_empty());
    }
}
