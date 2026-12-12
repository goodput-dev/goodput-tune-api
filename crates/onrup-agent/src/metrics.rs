//! Trainer-output regex parser. Extracts `(step, loss, lr, throughput)` rows.
//!
//! The patterns are tuned for axolotl / unsloth / TRL but kept generous so
//! noise lines yield no match (rather than wrong values). Anything that
//! doesn't match is left alone.

use std::sync::OnceLock;

use regex::Regex;

#[derive(Debug, Clone, Default)]
pub struct ParsedMetric {
    pub step: Option<i64>,
    /// Planned total steps, when the trainer says so.
    ///
    /// This is what makes a progress bar fillable. The agent cannot compute it:
    /// the real total depends on the trainer's own view of dataset size,
    /// batching, gradient accumulation, and any rounding it applies. Reading it
    /// back out of the trainer's output is therefore the authoritative source,
    /// not an estimate.
    pub total_steps: Option<i64>,
    pub loss: Option<f32>,
    pub lr: Option<f32>,
    pub throughput_tps: Option<f32>,
}

impl ParsedMetric {
    pub fn is_empty(&self) -> bool {
        self.step.is_none()
            && self.total_steps.is_none()
            && self.loss.is_none()
            && self.lr.is_none()
            && self.throughput_tps.is_none()
    }
}

fn step_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?i)\bstep[=:]\s*(\d+)").unwrap())
}
/// `max_steps=300`, `total_steps: 300`, `num_training_steps=300`.
/// This is what onrup's own trainer announces at startup.
fn declared_total_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r"(?i)\b(?:max_steps|total_steps|num_training_steps)[=:]\s*(\d+)").unwrap()
    })
}

/// `step 50/300` — an explicit step-of-total.
fn step_of_total_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?i)\bstep[=:\s]\s*(\d+)\s*/\s*(\d+)\b").unwrap())
}

/// The `50/300 [` of a tqdm progress bar, as HF Trainer and TRL emit.
///
/// Anchored on the bar glyph or the bracketed timing that follows, because a
/// bare `50/300` appears in dates, fractions, and file paths — matching it
/// unanchored would invent totals from unrelated log noise.
fn tqdm_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"[|\]]\s*(\d+)\s*/\s*(\d+)\s*\[").unwrap())
}

fn loss_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?i)\bloss[=:]\s*([0-9]+(?:\.[0-9]+)?)").unwrap())
}
fn lr_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?i)\blr[=:]\s*([0-9]+(?:\.[0-9]+)?(?:e[-+]?[0-9]+)?)").unwrap())
}
fn tps_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?i)\b(?:throughput|tps)[=:]\s*([0-9]+(?:\.[0-9]+)?)").unwrap())
}

pub fn parse_line(line: &str) -> ParsedMetric {
    // An explicit "step 50/300" or a tqdm bar carries both numbers at once and
    // is preferred over the looser single-value patterns.
    let paired = step_of_total_re()
        .captures(line)
        .or_else(|| tqdm_re().captures(line))
        .and_then(|c| {
            let done = c[1].parse::<i64>().ok()?;
            let total = c[2].parse::<i64>().ok()?;
            // A total of zero, or one below the current step, is not a total.
            (total > 0 && total >= done).then_some((done, total))
        });

    let step = paired.map(|(done, _)| done).or_else(|| {
        step_re()
            .captures(line)
            .and_then(|c| c[1].parse::<i64>().ok())
    });

    let total_steps = paired.map(|(_, total)| total).or_else(|| {
        declared_total_re()
            .captures(line)
            .and_then(|c| c[1].parse::<i64>().ok())
            .filter(|t| *t > 0)
    });
    let loss = loss_re()
        .captures(line)
        .and_then(|c| c[1].parse::<f32>().ok());
    let lr = lr_re()
        .captures(line)
        .and_then(|c| c[1].parse::<f32>().ok());
    let throughput_tps = tps_re()
        .captures(line)
        .and_then(|c| c[1].parse::<f32>().ok());
    ParsedMetric {
        step,
        total_steps,
        loss,
        lr,
        throughput_tps,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn axolotl_typical() {
        let line = "step=1234: loss=0.42 lr=1e-4 throughput=950";
        let m = parse_line(line);
        assert_eq!(m.step, Some(1234));
        assert!((m.loss.unwrap() - 0.42).abs() < 1e-6);
        assert!((m.lr.unwrap() - 1e-4).abs() < 1e-9);
        assert!((m.throughput_tps.unwrap() - 950.0).abs() < 1e-6);
    }

    #[test]
    fn trl_with_colons() {
        let line = "Step: 42 | Loss: 1.234 | LR: 0.0002";
        let m = parse_line(line);
        assert_eq!(m.step, Some(42));
        assert!((m.loss.unwrap() - 1.234).abs() < 1e-5);
        assert!((m.lr.unwrap() - 0.0002).abs() < 1e-6);
    }

    #[test]
    fn noisy_line_no_match() {
        let m = parse_line("Loading checkpoint from disk...");
        assert!(m.is_empty());
    }

    #[test]
    fn partial_match_ok() {
        let line = "loss=2.5 (no step here)";
        let m = parse_line(line);
        assert!(m.step.is_none());
        assert!((m.loss.unwrap() - 2.5).abs() < 1e-6);
    }

    #[test]
    fn reads_the_total_onrup_s_own_trainer_announces() {
        // scripts/train_unsloth.py logs this at startup.
        let m = parse_line("unsloth smoke trainer up; model=qwen3-0.6b; max_steps=300");
        assert_eq!(m.total_steps, Some(300));
    }

    #[test]
    fn reads_hf_trainer_tqdm_bars() {
        // What HF Trainer / TRL actually emit to stderr.
        let m = parse_line(" 17%|\u{2588}\u{258b}        | 50/300 [00:30<02:30,  1.66it/s]");
        assert_eq!(m.step, Some(50));
        assert_eq!(m.total_steps, Some(300));
    }

    #[test]
    fn reads_explicit_step_of_total() {
        let m = parse_line("step 50/300: loss=0.42");
        assert_eq!(m.step, Some(50));
        assert_eq!(m.total_steps, Some(300));
    }

    #[test]
    fn a_bare_fraction_is_not_a_total() {
        // The reason the tqdm pattern is anchored: dates, paths, and ratios all
        // contain `x/y`. Inventing a total from those would produce a progress
        // bar that jumps to a meaningless number.
        for line in [
            "loading shard 1/4 from /data/2026/08/18",
            "saved checkpoint to /mnt/out/step/200",
            "eval accuracy 3/4 correct",
        ] {
            assert_eq!(parse_line(line).total_steps, None, "line: {line}");
        }
    }

    #[test]
    fn nonsense_totals_are_rejected() {
        // A zero total would divide by zero downstream; a total below the
        // current step would render as over 100%.
        assert_eq!(parse_line("max_steps=0").total_steps, None);
        assert_eq!(parse_line("step 300/0").total_steps, None);
        assert_eq!(parse_line("| 300/50 [00:01<00:00]").total_steps, None);
    }

    #[test]
    fn step_only_lines_still_parse() {
        // The common case: most lines report progress without repeating the
        // total, and must not lose the step.
        let m = parse_line("step=7: loss=0.1429 lr=1e-4 throughput=150");
        assert_eq!(m.step, Some(7));
        assert_eq!(m.total_steps, None);
        assert_eq!(m.loss, Some(0.1429));
    }
}
