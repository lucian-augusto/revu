//! `[assistant]`: the AI assistant's limits.

use anyhow::bail;
use serde::Deserialize;
use toml::Spanned;

/// The most one turn of the assistant may spend, in dollars at API prices
/// as Claude Code counts them (on a Claude plan it counts against the plan's
/// usage instead of being billed). There is always one: past it, the turn
/// stops and the reviewer decides whether it goes on. Kept in cents, so it
/// compares exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CostCap {
    cents: u32,
}

impl CostCap {
    /// Without a setting: enough for a full review of most pull requests.
    pub const DEFAULT: Self = Self { cents: 100 };
    /// The highest the file may set: without a ceiling, a large number would
    /// be no cap in all but name.
    pub const MAX: Self = Self { cents: 2_000 };

    pub fn dollars(self) -> f64 {
        f64::from(self.cents) / 100.0
    }
}

impl Default for CostCap {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// What the section sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Assistant {
    pub max_cost_per_turn: CostCap,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Section {
    /// Dollars; with where it is in the file, to say so when it's wrong.
    max_cost_per_turn: Option<Spanned<f64>>,
}

/// The section's values, checked; `text` is the whole file, for the line.
pub(super) fn read(section: &Section, text: &str) -> anyhow::Result<Assistant> {
    let Some(cap) = &section.max_cost_per_turn else {
        return Ok(Assistant::default());
    };
    let dollars = *cap.get_ref();
    let cents = (dollars * 100.0).round();
    if !(1.0..=f64::from(CostCap::MAX.cents)).contains(&cents) {
        let line = text.as_bytes()[..cap.span().start.min(text.len())]
            .iter()
            .filter(|&&b| b == b'\n')
            .count()
            + 1;
        bail!(
            "line {line}: in [assistant] max_cost_per_turn: {dollars} isn't a cap revu takes. \
             It's dollars per turn, from 0.01 to {:.2}; there is always a cap.",
            CostCap::MAX.dollars()
        );
    }
    // Checked above: a whole number from 1 to MAX's cents.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let cents = cents as u32;
    Ok(Assistant {
        max_cost_per_turn: CostCap { cents },
    })
}

#[cfg(test)]
mod tests {
    use super::super::parse;
    use super::*;

    fn cap(text: &str) -> CostCap {
        parse(text).unwrap().assistant.max_cost_per_turn
    }

    fn error(text: &str) -> String {
        format!("{:#}", parse(text).unwrap_err())
    }

    #[test]
    fn the_cap_is_a_dollar_unless_set() {
        assert_eq!(cap(""), CostCap::DEFAULT);
        assert_eq!(cap("[assistant]"), CostCap::DEFAULT);
        assert_eq!(CostCap::DEFAULT.dollars(), 1.0);
        assert_eq!(cap("[assistant]\nmax_cost_per_turn = 2.5").dollars(), 2.5);
        // A whole number is dollars too.
        assert_eq!(cap("[assistant]\nmax_cost_per_turn = 3").dollars(), 3.0);
        assert_eq!(cap("[assistant]\nmax_cost_per_turn = 0.01").dollars(), 0.01);
        assert_eq!(cap("[assistant]\nmax_cost_per_turn = 20").dollars(), 20.0);
    }

    #[test]
    fn there_is_always_a_cap_and_it_has_a_ceiling() {
        for wrong in ["0", "0.004", "-1", "20.01", "1000", "inf", "nan", "-inf"] {
            let message = error(&format!(
                "[favourites]\n\n[assistant]\nmax_cost_per_turn = {wrong}"
            ));
            assert!(message.contains("line 4"), "{wrong}: {message}");
            assert!(message.contains("from 0.01 to 20.00"), "{wrong}: {message}");
        }
        let text = error("[assistant]\nmax_cost_per_turn = \"lots\"");
        assert!(text.contains("line 2"), "{text}");
    }
}
