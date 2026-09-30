# Spec Delta

## ADDED Requirements

### Requirement: Times in local time
Every time klenba shows, in `klenba status`, `klenba devices` and the background sync's log file, SHALL be in the computer's local time zone, written as `YYYY-MM-DD HH:MM` (with seconds in the log file).

#### Scenario: Status in local time
- **WHEN** the computer's time zone is nine and a half hours ahead of UTC and the last sync was at 03:34 UTC
- **THEN** `klenba status` shows the last sync at 13:04 local time on the same date

#### Scenario: Devices in local time
- **WHEN** a user runs `klenba devices`
- **THEN** each device's last-seen time is shown in the computer's local time zone
