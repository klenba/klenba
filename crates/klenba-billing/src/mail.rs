//! The emails the service writes (the `hosted-billing` spec: "A payment makes an account",
//! "A lapse makes the account read-only", "Deletion after the grace period"). Plain text,
//! one line to a paragraph so that every mail client wraps it itself, and no HTML: the
//! words are checked against the terms on the site, and what they promise is what the
//! rules do. Sending is [`crate::Mailer`]'s, which the Workers implement.
//!
//! The provider sends the receipts. These are the ones it cannot: the invite code, and the
//! two warnings before a deletion.

use crate::GRACE_DAYS;
use crate::record::Subscription;

/// Where customers write, as on the site's contact page.
pub const SUPPORT: &str = "support@klenba.app";

/// Where a lapsed customer subscribes again. The returning path is on the pricing page's
/// checkout (task 7.3): the mail names it, so the page must keep the words "I'm returning".
pub const RETURN_URL: &str = "https://klenba.app/pricing";

/// An email to write out: the sender's address and name are the sending Worker's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub to: String,
    pub subject: String,
    pub body: String,
}

/// A day, as `2027-01-15`, in UTC. Dates in the mail are days, never times of day: a
/// customer in another time zone must not read a different day from the one that counts.
pub fn utc_date(unix: i64) -> String {
    let days = unix.div_euclid(86_400);
    // Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// The code a new customer signs up with.
pub fn invite_message(to: &str, username: &str, code: &str, expires_at: i64) -> Message {
    let body = format!(
        "Thank you for subscribing to klenba.\n\n\
         Your username is {username}. Your invite code is:\n\n\
         {code}\n\n\
         It works once, until {}. Install klenba from https://klenba.app/install, then run:\n\n\
         klenba signup https://api.klenba.app\n\n\
         klenba asks for the code, then for a password, and shows you 24 recovery words. \
         Write them down on paper and keep them somewhere safe. They are the only way back \
         into your account if you forget your password, and nobody at klenba can recover \
         your account for you.\n\n\
         Questions: {SUPPORT}\n",
        utc_date(expires_at)
    );
    Message {
        to: to.to_owned(),
        subject: "Your klenba invite code".to_owned(),
        body,
    }
}

/// A lapse began: read-only now, deleted on `deletes_on`.
pub fn lapse_message(to: &Subscription, deletes_on: i64) -> Message {
    let date = utc_date(deletes_on);
    let body = format!(
        "Hello {},\n\n\
         Your klenba subscription is no longer active, so your account is now read-only. You \
         can still download everything you stored, and you cannot upload.\n\n\
         If there is no successful payment before {date}, your account and all of its data \
         will be deleted on that day, {GRACE_DAYS} days after the subscription ended. \
         Deletion cannot be undone, and we cannot restore it.\n\n\
         To keep your files, subscribe again before then: go to {RETURN_URL}, choose a plan \
         and choose \"I'm returning\". We send a code to this address to show the account is \
         yours. Enter it, pay, and your files and uploads are back as you left them. If the \
         code does not arrive, write to {SUPPORT}.\n\n\
         If you would rather keep a copy of your files yourself, they are on the computers \
         where klenba syncs them.\n",
        to.username
    );
    Message {
        to: to.email.clone(),
        subject: format!("Your klenba subscription has ended: your data will be deleted on {date}"),
        body,
    }
}

/// The last warning, sent 7 days before the deletion at the latest.
pub fn final_warning_message(to: &Subscription, deletes_on: i64) -> Message {
    let date = utc_date(deletes_on);
    let body = format!(
        "Hello {},\n\n\
         This is the last reminder: your klenba account and all of its data will be deleted \
         on {date} unless a payment succeeds before then. Deletion cannot be undone, and we \
         cannot restore it.\n\n\
         Your account is read-only until then: you can still download everything.\n\n\
         To keep your files, subscribe again now: go to {RETURN_URL}, choose a plan and \
         choose \"I'm returning\". We send a code to this address to show the account is \
         yours. Enter it and pay, and your files and uploads are back as you left them. If \
         the code does not arrive, write to {SUPPORT} today.\n",
        to.username
    );
    Message {
        to: to.email.clone(),
        subject: format!("Last reminder: your klenba data will be deleted on {date}"),
        body,
    }
}

/// The code a returning customer enters to prove the account is theirs. It says how long
/// it works, not until when: a time of day would be read in another time zone.
pub fn return_code_message(to: &Subscription, code: &str) -> Message {
    let minutes = crate::returning::CODE_TTL / 60;
    let body = format!(
        "Hello {},\n\n\
         Someone asked to return to the klenba account {}. If that was you, enter this code \
         on the page where you asked:\n\n\
         {code}\n\n\
         It works for {minutes} minutes and allows {} tries. After that, ask for a new one.\n\n\
         If it was not you, ignore this message. Nothing changes until the code is entered \
         and a payment is made.\n\n\
         Questions: {SUPPORT}\n",
        to.username,
        to.username,
        crate::returning::MAX_TRIES
    );
    Message {
        to: to.email.clone(),
        subject: "Your klenba code to return to your account".to_owned(),
        body,
    }
}

/// The page where a customer whose name was taken after they paid chooses another. The
/// token follows a `#`, so the page that reads it does not send it to a server or a log.
pub const CHOOSE_NAME_URL: &str = "https://klenba.app/choose-name";

/// The name chosen at the checkout was taken just before the payment went through.
pub fn name_taken_message(to: &str, token: &str) -> Message {
    let body = format!(
        "Thank you for subscribing to klenba.\n\n\
         The username you chose was taken by someone else just before your payment went \
         through, so no account has been made yet. Your payment is kept: choose another \
         username and your account is made at once.\n\n\
         {CHOOSE_NAME_URL}#{token}\n\n\
         The link is yours alone. It stays valid until you choose a name.\n\n\
         If you would rather not have klenba, or the link does not work, write to {SUPPORT}.\n"
    );
    Message {
        to: to.to_owned(),
        subject: "Choose another klenba username: yours was just taken".to_owned(),
        body,
    }
}

#[cfg(test)]
mod tests;
