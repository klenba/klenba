//! How strong a new password must be.
//!
//! The server stores what an attacker would need to guess passwords offline, one Argon2id
//! run per guess, so new passwords must resist that. zxcvbn estimates how many guesses a
//! password would take, spotting dictionary words, names, dates, keyboard walks, repeats
//! and substitutions.

use zxcvbn::{Score, zxcvbn};

/// The weakest acceptable score: "safely unguessable, moderate protection from an
/// offline slow-hash attack".
pub const MIN_SCORE: Score = Score::Three;

pub const PASSPHRASE_ADVICE: &str =
    "A passphrase of four or more random words is strong and easy to remember.";

/// `Err(explanation)` when a new password is too easy to guess. The username, the
/// server's host and "klenba" count as words an attacker would try first.
pub fn check(password: &str, username: &str, server_host: &str) -> Result<(), String> {
    let mut known: Vec<&str> = vec!["klenba", username, server_host];
    known.extend(
        server_host
            .split(['.', '-', ':'])
            .filter(|part| part.len() > 2),
    );
    let estimate = zxcvbn(password, &known);
    if estimate.score() >= MIN_SCORE {
        return Ok(());
    }
    let mut lines = vec!["That password is too easy to guess.".to_owned()];
    if let Some(feedback) = estimate.feedback() {
        if let Some(warning) = feedback.warning() {
            lines.push(warning.to_string());
        }
        lines.extend(feedback.suggestions().iter().map(|s| s.to_string()));
    }
    lines.push(PASSPHRASE_ADVICE.to_owned());
    Err(lines.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER: &str = "margaret";
    const HOST: &str = "files.example.org";

    #[test]
    fn weak_passwords_are_refused() {
        for weak in [
            "password123",
            "Summer2026!",
            "margaret2026",
            "qwertyuiop",
            "klenba2026",
            "aaaaaaaaaaaa",
        ] {
            assert!(check(weak, USER, HOST).is_err(), "{weak} should be refused");
        }
    }

    #[test]
    fn the_username_and_server_count_against_a_password() {
        // Strong to zxcvbn on its own, but built from the username.
        assert_eq!(zxcvbn("Zorblax2026!", &[]).score(), Score::Four);
        assert!(check("Zorblax2026!", "zorblax", HOST).is_err());
        assert!(check("files.example.org", USER, HOST).is_err());
    }

    #[test]
    fn random_passphrases_are_accepted() {
        for strong in [
            "plinth marmot cider oboe",
            "gravel-tulip-ferment-quasar",
            "vK9#q2Lr!x7Pz",
        ] {
            assert!(
                check(strong, USER, HOST).is_ok(),
                "{strong} should be accepted"
            );
        }
    }

    #[test]
    fn refusals_explain_themselves() {
        let explanation = check("password123", USER, HOST).unwrap_err();
        assert!(explanation.starts_with("That password is too easy to guess."));
        assert!(explanation.ends_with(PASSPHRASE_ADVICE));
        assert!(
            explanation.len()
                > "That password is too easy to guess. ".len() + PASSPHRASE_ADVICE.len(),
            "{explanation}"
        );
    }
}
