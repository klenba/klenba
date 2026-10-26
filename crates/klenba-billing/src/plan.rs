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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plans_are_100_gb_500_gb_and_1_tb() {
        let sizes: Vec<u64> = Plan::ALL.iter().map(|p| p.quota_bytes()).collect();
        assert_eq!(sizes, [100_000_000_000, 500_000_000_000, 1_000_000_000_000]);
    }
}
