//! The plans: three sizes, each billed monthly or yearly. A plan sets the quota.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Plan {
    Gb100,
    Gb500,
    Tb1,
}

impl Plan {
    pub const ALL: [Plan; 3] = [Plan::Gb100, Plan::Gb500, Plan::Tb1];

    /// The quota the plan gives, in bytes. Decimal, as the site and `klenba admin quota`
    /// (`500GB`) count them.
    /// The name the records keep.
    pub fn as_str(self) -> &'static str {
        match self {
            Plan::Gb100 => "gb100",
            Plan::Gb500 => "gb500",
            Plan::Tb1 => "tb1",
        }
    }

    pub fn parse(text: &str) -> Option<Plan> {
        Plan::ALL.into_iter().find(|p| p.as_str() == text)
    }

    pub fn quota_bytes(self) -> u64 {
        match self {
            Plan::Gb100 => 100_000_000_000,
            Plan::Gb500 => 500_000_000_000,
            Plan::Tb1 => 1_000_000_000_000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Period {
    Monthly,
    Yearly,
}

impl Period {
    pub fn as_str(self) -> &'static str {
        match self {
            Period::Monthly => "monthly",
            Period::Yearly => "yearly",
        }
    }

    pub fn parse(text: &str) -> Option<Period> {
        [Period::Monthly, Period::Yearly]
            .into_iter()
            .find(|p| p.as_str() == text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip_and_match_the_serialised_form() {
        for plan in Plan::ALL {
            assert_eq!(Plan::parse(plan.as_str()), Some(plan));
            assert_eq!(
                serde_json::to_string(&plan).unwrap(),
                format!("\"{}\"", plan.as_str())
            );
        }
        for period in [Period::Monthly, Period::Yearly] {
            assert_eq!(Period::parse(period.as_str()), Some(period));
            assert_eq!(
                serde_json::to_string(&period).unwrap(),
                format!("\"{}\"", period.as_str())
            );
        }
        assert_eq!(Plan::parse("gb200"), None);
    }

    #[test]
    fn the_plans_are_100_gb_500_gb_and_1_tb() {
        let sizes: Vec<u64> = Plan::ALL.iter().map(|p| p.quota_bytes()).collect();
        assert_eq!(sizes, [100_000_000_000, 500_000_000_000, 1_000_000_000_000]);
    }
}
