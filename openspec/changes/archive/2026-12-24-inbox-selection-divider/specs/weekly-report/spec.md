## MODIFIED Requirements

### Requirement: Last-working-day report reminder and clearance

Riposte MUST find the user's last working day of the current ISO week from configured working days and days off (shifting earlier when the normal final working day is off) and show `Time to draft your weekly report.` starting 3 hours before daily working-hours end. Visiting Week or writing a report for that week MUST clear the reminder for that week.

#### Scenario: Reminder shifts when Friday is a day off and clears on Week visit or write

- **WHEN** working hours are `09:00-17:00` Monday through Friday and Friday is listed in days off
- **THEN** the reminder activates at 14:00 on Thursday and clears once the user visits Week or writes the report for that week
