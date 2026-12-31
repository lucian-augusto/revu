//! What an agent spends, in the unit it reports.

use std::fmt;

/// What an agent counts its spending in. revu never converts one into the
/// other: what an ACU costs depends on the contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    /// Dollars at API prices, as Claude Code counts them.
    Dollars,
    /// Agent Compute Units, as Devin counts them.
    Acus,
}

/// An amount an agent spent, or may spend.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spend {
    pub amount: f64,
    pub unit: Unit,
}

impl Spend {
    pub fn dollars(amount: f64) -> Self {
        Self {
            amount,
            unit: Unit::Dollars,
        }
    }

    pub fn acus(amount: f64) -> Self {
        Self {
            amount,
            unit: Unit::Acus,
        }
    }
}

/// `$0.42`, or `0.021 ACU`: an ACU is worth more than a dollar, so it gets
/// one more decimal, and none it doesn't need.
impl fmt::Display for Spend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.unit {
            Unit::Dollars => write!(f, "${:.2}", self.amount),
            Unit::Acus => {
                let amount = format!("{:.3}", self.amount);
                let amount = amount.trim_end_matches('0').trim_end_matches('.');
                write!(f, "{amount} ACU")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_unit_is_shown_its_own_way() {
        for (spend, shown) in [
            (Spend::dollars(1.0), "$1.00"),
            (Spend::dollars(0.4213), "$0.42"),
            (Spend::acus(0.5), "0.5 ACU"),
            (Spend::acus(0.0214), "0.021 ACU"),
            (Spend::acus(10.0), "10 ACU"),
            (Spend::acus(0.0), "0 ACU"),
        ] {
            assert_eq!(spend.to_string(), shown);
        }
    }
}
