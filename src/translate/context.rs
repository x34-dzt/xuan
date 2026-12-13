//! What the translator sees besides the sentence itself.
//!
//! Policy:
//! - Keep a rolling window of the last few sentences, across turns. A reply only
//!   makes sense next to the question it answers, so context is not reset per turn.
//! - Mark turns and speakers, so the model knows who is talking and where a pause was.
//! - Say whether the new sentence continues the previous one (it was cut during
//!   non-stop speech), so the model translates it as a continuation, not a new thought.
//! - After a long silence, start fresh: it's probably a new scene and old lines would mislead.

use crate::config::ContextConfig;
use crate::stt::Segment;
use std::{collections::VecDeque, fmt::Write, sync::Arc, time::Duration};
use tokio::time::Instant;

const SENTENCE_END: [char; 8] = ['。', '！', '？', '…', '!', '?', '.', '”'];

struct Line {
    zh: Arc<str>,
    speaker: Option<Arc<str>>,
    new_turn: bool,
}

pub struct Context {
    lines: VecDeque<Line>,
    capacity: usize,
    reset_after: Duration,
    last_at: Option<Instant>,
}

impl Context {
    pub fn new(cfg: &ContextConfig) -> Self {
        Self {
            lines: VecDeque::with_capacity(cfg.lines + 1),
            capacity: cfg.lines,
            reset_after: cfg.reset_after,
            last_at: None,
        }
    }

    /// Builds the user message for `segment`, then remembers it for the next one.
    pub fn prompt_for(&mut self, segment: &Segment) -> String {
        if self.last_at.is_some_and(|t| segment.committed_at - t >= self.reset_after) {
            self.lines.clear();
        }
        self.last_at = Some(segment.committed_at);

        let continues = !segment.new_turn
            && self.lines.back().is_some_and(|prev| !prev.zh.trim_end().ends_with(SENTENCE_END));
        let msg = self.render(segment, continues);

        if self.capacity > 0 {
            if self.lines.len() == self.capacity {
                self.lines.pop_front();
            }
            self.lines.push_back(Line {
                zh: segment.zh.clone(),
                speaker: segment.speaker.clone(),
                new_turn: segment.new_turn,
            });
        }
        msg
    }

    fn render(&self, segment: &Segment, continues: bool) -> String {
        let mut msg = String::with_capacity(96 + segment.zh.len() * (self.lines.len() + 1) * 2);
        if !self.lines.is_empty() {
            msg.push_str("Context:\n");
            for (i, line) in self.lines.iter().enumerate() {
                if line.new_turn && i > 0 {
                    msg.push_str("(pause)\n");
                }
                push_line(&mut msg, line.speaker.as_deref(), &line.zh);
            }
            if segment.new_turn {
                msg.push_str("(pause)\n");
            }
            msg.push('\n');
        }
        msg.push_str(if continues { "Translate (continues the last context line):\n" } else { "Translate:\n" });
        push_line(&mut msg, segment.speaker.as_deref(), &segment.zh);
        msg.pop();
        msg
    }
}

fn push_line(msg: &mut String, speaker: Option<&str>, zh: &str) {
    match speaker {
        Some(s) => {
            let _ = writeln!(msg, "[{s}] {zh}");
        }
        None => {
            let _ = writeln!(msg, "{zh}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(zh: &str, speaker: Option<&str>, new_turn: bool, at: Instant) -> Segment {
        Segment { id: 0, zh: zh.into(), speaker: speaker.map(Into::into), new_turn, committed_at: at }
    }

    fn ctx(lines: usize) -> Context {
        Context::new(&ContextConfig { lines, reset_after: Duration::from_secs(30) })
    }

    #[test]
    fn first_sentence_has_no_context() {
        let mut c = ctx(4);
        let t = Instant::now();
        assert_eq!(c.prompt_for(&seg("你好。", None, true, t)), "Translate:\n你好。");
    }

    #[test]
    fn replies_keep_context_with_speakers_and_pauses() {
        let mut c = ctx(4);
        let t = Instant::now();
        c.prompt_for(&seg("你有什么话想说？", Some("speaker_0"), true, t));
        let reply = c.prompt_for(&seg("我会想你的。", Some("speaker_1"), true, t + Duration::from_secs(2)));
        assert_eq!(reply, "Context:\n[speaker_0] 你有什么话想说？\n(pause)\n\nTranslate:\n[speaker_1] 我会想你的。");
    }

    #[test]
    fn cut_sentence_is_marked_as_a_continuation() {
        let mut c = ctx(4);
        let t = Instant::now();
        c.prompt_for(&seg("然后是我们最后一次", None, true, t));
        let next = c.prompt_for(&seg("一起逛操场。", None, false, t));
        assert!(next.starts_with("Context:\n然后是我们最后一次\n\nTranslate (continues the last context line):\n"));

        // After a pause it's a new thought, even if the last line had no punctuation.
        let after_pause = c.prompt_for(&seg("走吧", None, true, t + Duration::from_secs(2)));
        assert!(after_pause.contains("\nTranslate:\n走吧"));
    }

    #[test]
    fn window_rolls_and_long_silence_resets() {
        let mut c = ctx(2);
        let t = Instant::now();
        for (i, zh) in ["一。", "二。", "三。"].into_iter().enumerate() {
            c.prompt_for(&seg(zh, None, false, t + Duration::from_secs(i as u64)));
        }
        let msg = c.prompt_for(&seg("四。", None, false, t + Duration::from_secs(3)));
        assert_eq!(msg, "Context:\n二。\n三。\n\nTranslate:\n四。");

        let fresh = c.prompt_for(&seg("五。", None, true, t + Duration::from_secs(60)));
        assert_eq!(fresh, "Translate:\n五。");
    }

    #[test]
    fn zero_lines_means_no_context() {
        let mut c = ctx(0);
        let t = Instant::now();
        c.prompt_for(&seg("一。", None, true, t));
        assert_eq!(c.prompt_for(&seg("二。", None, false, t)), "Translate:\n二。");
    }
}
