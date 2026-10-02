## MODIFIED Requirements

### Requirement: Offline and retrying
When the server cannot be reached, answers with an error or asks the client to slow down, or the key store is not available yet, the daemon SHALL mark itself offline and retry, waiting 1 second and then twice as long each time up to 60 seconds, and at least as long as the server asked. A change in the folder SHALL make it retry at once. While it is offline, a change in the computer's network addresses (one added, removed or changed on any interface) SHALL also make it retry within a few seconds, without waiting out the backoff, except that it SHALL still wait as long as the server asked. While it is online, a change in the network SHALL start nothing. When a retry succeeds it SHALL carry on normally, without a restart.

#### Scenario: Leaving the home network
- **WHEN** a laptop running the daemon moves between networks and the server is briefly unreachable
- **THEN** the daemon shows as offline, and syncs again on its own once the server can be reached

#### Scenario: The network comes back
- **WHEN** the daemon has been offline long enough to wait 60 seconds between retries, and the computer then joins a network
- **THEN** it retries within a few seconds of getting an address, and syncs

#### Scenario: A change while online
- **WHEN** the daemon is online and the computer's addresses change
- **THEN** no cycle starts because of it

#### Scenario: Keychain not ready at login
- **WHEN** the daemon starts before the system keychain is available
- **THEN** it waits and retries instead of failing, and syncs once the keys can be read
