//! The Worker's configuration, read as the Worker will: the price list in `wrangler.toml`
//! names each of the six plans once.

use klenba_billing::paddle::Prices;
use klenba_billing::{Period, Plan};

fn setting(name: &str) -> String {
    let toml = include_str!("../wrangler.toml");
    let line = toml
        .lines()
        .find(|l| l.starts_with(&format!("{name} = ")))
        .unwrap_or_else(|| panic!("{name} is not set in wrangler.toml"));
    let value = line.split_once(" = ").unwrap().1.trim();
    value.trim_matches(|c| c == '\'' || c == '"').to_owned()
}

#[test]
fn the_price_list_names_each_plan_in_each_period_once() {
    let prices = Prices::parse(&setting("PADDLE_PRICES")).unwrap();
    let json: std::collections::BTreeMap<String, String> =
        serde_json::from_str(&setting("PADDLE_PRICES")).unwrap();
    assert_eq!(json.len(), 6);
    for plan in Plan::ALL {
        for period in [Period::Monthly, Period::Yearly] {
            let ids: Vec<&String> = json
                .keys()
                .filter(|id| prices.lookup(id) == Some((plan, period)))
                .collect();
            assert_eq!(ids.len(), 1, "{plan:?} {period:?}: {ids:?}");
        }
    }
    assert!(json.keys().all(|id| id.starts_with("pri_")));
}

#[test]
fn the_api_address_is_a_paddle_one_over_https() {
    let url = setting("PADDLE_API_URL");
    assert!(
        url == "https://sandbox-api.paddle.com" || url == "https://api.paddle.com",
        "{url}"
    );
}
