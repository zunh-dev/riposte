## ADDED Requirements

### Requirement: Clear actions and status across dashboards

The desktop and terminal dashboards SHALL identify the next action or the reason for waiting in plain language. Decision prompts MUST distinguish approval, merge and approval followed by merge. Where recovery is available, feedback SHOULD name the next step. Weekly summaries MUST label counts of agent questions separately from other agent actions and describe elapsed times using the measured interval.

#### Scenario: An agent needs permission

- **WHEN** an agent requests permission for approval and merge
- **THEN** the status names the agent and both actions, and the user still reviews the plan before confirming

#### Scenario: A reviewer reads the weekly summary

- **WHEN** the reviewer opens Week
- **THEN** the summary identifies agent questions and time from readiness to merge, and the Week screen displays the weekly report reminder at most once without assuming a fixed weekday
