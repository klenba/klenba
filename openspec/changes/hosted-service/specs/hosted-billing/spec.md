## ADDED Requirements

### Requirement: A payment makes an account
When a customer's first subscription payment for a plan succeeds, the billing service SHALL create an invite for the username the customer chose and set that user's quota to the plan's size. The customer SHALL see the invite code on the page they return to after paying, and SHALL be sent it by email. The plans SHALL be 100 GB, 500 GB and 1 TB. Provisioning SHALL happen without any action by the operator.

#### Scenario: A customer pays for a plan
- **WHEN** the first payment for the 500 GB plan succeeds for the username `ana`
- **THEN** an invite for `ana` exists, `ana`'s quota is 500 GB once the account is created, the post-payment page shows the invite code and an email carries it

#### Scenario: The same payment is reported twice
- **WHEN** the provider sends the event for one payment two times
- **THEN** exactly one invite exists and the customer receives one code

#### Scenario: The username is taken
- **WHEN** the customer enters a username that has an account or an unexpired invite
- **THEN** the checkout page says so before any payment is taken, and says how a returning customer proves the account is theirs

#### Scenario: The username is taken between the check and the payment
- **WHEN** the payment succeeds and the invite cannot be created because the username has since been taken
- **THEN** the payment is kept, no account or quota is made, and the customer is told on the page they return to and by email that the name was taken, and can choose another name from either

#### Scenario: The customer chooses another name
- **WHEN** a customer whose chosen name was taken after payment chooses a free name, from the page or from the emailed link
- **THEN** the invite is made for that name with the plan's quota, the code is shown and mailed, and exactly one invite exists however many times the choice is submitted

#### Scenario: Another name is taken too
- **WHEN** the name the customer chooses is also taken
- **THEN** they are told so and may choose again, and nothing is created for the taken name

#### Scenario: Only the payer can choose
- **WHEN** a request to choose a name does not carry the token of that payment
- **THEN** it is refused and changes nothing

### Requirement: Only the provider's signed events act
The billing service SHALL act only on events whose signature verifies against the provider's secret. An event with a missing or wrong signature SHALL be rejected and SHALL change nothing. An event SHALL be safe to receive more than once and out of order: the account's state SHALL be the one the provider's latest state for the subscription gives.

#### Scenario: A forged event
- **WHEN** a request to the billing service carries no valid signature
- **THEN** it is rejected, and no invite, quota or deletion follows

#### Scenario: Events arrive out of order
- **WHEN** the cancellation event arrives before the event for the payment that preceded it
- **THEN** the account ends in the cancelled state, not the paid one

### Requirement: A change of plan
When a subscription moves to another plan, the billing service SHALL set the user's quota to the new plan's size. A user whose usage exceeds the new quota SHALL keep every file and download them, and SHALL be unable to upload until their usage is below the quota.

#### Scenario: Upgrade
- **WHEN** a customer moves from 100 GB to 500 GB
- **THEN** their quota becomes 500 GB

#### Scenario: Downgrade below usage
- **WHEN** a customer using 300 GB moves to the 100 GB plan
- **THEN** nothing is deleted, downloads work, and uploads fail with `over_quota`

### Requirement: A lapse makes the account read-only
When a subscription is cancelled, or the provider stops retrying a failed payment, the billing service SHALL set the user's quota to zero, so that every upload fails with `over_quota`, however much the user deletes, and downloads work, and SHALL record when the lapse began. A failed payment the provider is still retrying SHALL NOT start a lapse. The customer SHALL be emailed when the lapse begins, saying when the data will be deleted and how to return to the account. A payment that succeeds during a lapse SHALL restore the plan's quota and clear the lapse.

#### Scenario: A subscription is cancelled
- **WHEN** a customer using 80 GB cancels
- **THEN** their quota becomes zero, their files can be downloaded, an upload is refused with `over_quota`, and they receive an email with the deletion date

#### Scenario: Deleting files during a lapse
- **WHEN** a lapsed customer deletes 20 GB of their 80 GB
- **THEN** an upload is still refused with `over_quota`

#### Scenario: A payment is still being retried
- **WHEN** a renewal charge fails and the provider will try again
- **THEN** the quota does not change

#### Scenario: The customer pays again
- **WHEN** a lapsed customer's payment succeeds on day 20 of the lapse
- **THEN** the quota is the plan's size and the lapse no longer counts

### Requirement: A lapsed customer can return to their account
A customer whose account is lapsed and not yet deleted SHALL be able to subscribe again to the same account, without the operator. They SHALL first prove the account is theirs with a one-time code sent to the address on the account's old subscription. The answer to asking for a code SHALL be the same for an account that is lapsed, one that is active and one that does not exist. A code SHALL expire after 15 minutes and allow 5 tries, and codes SHALL be limited per username and per address. When the new subscription's first payment succeeds, the billing service SHALL attach it to the existing account, clear the lapse, restore the plan's quota and use the new subscription's address, and SHALL NOT create an invite. After the account has been deleted, its username SHALL be an ordinary free name.

#### Scenario: A customer returns
- **WHEN** the owner of a lapsed account enters its username, enters the code sent to the old address and pays for a plan
- **THEN** their files are as they left them, the quota is the new plan's size, uploads work, and the lapse and the deletion date no longer count

#### Scenario: A wrong or expired code
- **WHEN** the code entered is wrong, older than 15 minutes, or the fifth try has failed
- **THEN** the checkout does not open for that account, and a new code must be asked for

#### Scenario: An account that cannot be returned to
- **WHEN** someone asks for a code for a username that is active, unknown or already deleted
- **THEN** the page's answer is the same as for a lapsed account, and no code is sent

#### Scenario: The account is deleted first
- **WHEN** the customer comes back after the 60 days and the deletion
- **THEN** the username is free and the ordinary checkout makes a new account with a new invite

#### Scenario: A return while the deletion pass runs
- **WHEN** a returning customer's first payment is attached during the daily deletion pass
- **THEN** the pass sees the cleared lapse before it disables the user, and nothing is deleted

### Requirement: Deletion after the grace period
When an account has been lapsed for 60 days without a successful payment, the billing service SHALL delete the user and the data of the namespaces they own. Before that, it SHALL email the customer at least once more, no later than 7 days before the deletion. It SHALL NOT delete an account whose subscription the provider reports as active. It SHALL record each deletion (the username, the time, the usage) in a log that survives the account. It SHALL have a dry-run mode that reports what it would delete and deletes nothing.

#### Scenario: The grace period ends
- **WHEN** an account has been lapsed for 60 days
- **THEN** the user and their data are deleted and the log records it

#### Scenario: An active subscription
- **WHEN** the provider reports an account's subscription as active, whatever the local record says
- **THEN** nothing is deleted

#### Scenario: Dry run
- **WHEN** the deletion job runs in dry-run mode on an account past 60 days
- **THEN** it lists the account and deletes nothing

#### Scenario: A warning before deletion
- **WHEN** an account is 7 days from deletion
- **THEN** the customer has been emailed the date, and the deletion does not run for an account that was not warned

### Requirement: The terms are shown before payment
The checkout page SHALL state, before the customer pays, that files are encrypted so that a lost key cannot be recovered by the operator, and what happens to the data when payment stops.

#### Scenario: Reading the terms
- **WHEN** a customer opens the checkout page
- **THEN** the lost-key rule and the lapse and deletion policy are on the page they pay from

### Requirement: Secrets stay out of pages and logs
The provider's webhook secret and the credential the billing service uses against the API SHALL be held as the billing service's secrets. They SHALL NOT appear in the pages, the logs or any response.

#### Scenario: A failing call
- **WHEN** the call to the API fails
- **THEN** the log records the failure without the credential

### Requirement: The public service cannot delete
The part of the billing service that receives the provider's events and serves the pages SHALL hold no credential that can disable or delete a user. Deletion SHALL run only in a part with no public route, started by the clock.

#### Scenario: A compromised webhook handler
- **WHEN** the public part is made to call the API's disable or delete routes with the credential it holds
- **THEN** the API refuses both

### Requirement: A yearly plan lapses when its paid term ends
A customer on a yearly plan who cancels SHALL keep the plan's quota until the end of the term they paid for. The lapse SHALL begin when that term ends without a renewal.

#### Scenario: Cancelling a yearly plan in month 3
- **WHEN** a yearly customer cancels in the third month
- **THEN** their quota stays at the plan's size until the term ends, and the lapse begins then

### Requirement: A public site describes the service
A site at the service's own domain SHALL describe what the service is and how it keeps files private, SHALL list the plans with their prices, SHALL give the installation commands, and SHALL carry the terms of service, the privacy policy and the refund policy and a way to contact the operator. What the site says about the operator's visibility into files SHALL match the format's threat model, and what it says about lapse and deletion SHALL match this specification.

#### Scenario: Reading the site before buying
- **WHEN** a visitor opens the site
- **THEN** they can find the plans and prices, the install commands, the terms, the privacy policy, the refund policy and a contact address without signing in

#### Scenario: What the operator can see
- **WHEN** the site says what the operator can see of a customer's files
- **THEN** it lists what the format's threat model lists and claims no more privacy than that
