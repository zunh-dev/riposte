## MODIFIED Requirements

### Requirement: Scannable 2-column Keyboard shortcuts modal and subtle micro-animations

The **Keyboard shortcuts** modal SHALL present one clear action per row across two columns using tactile keycaps that clearly separate alternatives, ranges, and chords while reflecting configured `[keys]` bindings, with an upper-right close icon button. Subtle one-shot UI transitions (queue chevrons, toasts, popovers, modals, and expanded History) SHALL stay fast (<= 150 ms), disable cleanly under reduced motion, and leave row selection and terminal input instantaneous.

#### Scenario: Keyboard shortcuts modal displays tactile keycaps and close icon button

- **WHEN** the user opens **Keyboard shortcuts** (`?`)
- **THEN** the modal renders two columns with a subtle upper-right `×` close icon button (no filled `Close` or `Cancel` pill), dedicated rows per action, range keycaps for team and option numbers, and dynamic custom bindings without concatenating unrelated actions

## ADDED Requirements

### Requirement: Unified desktop modal close icons and confirmation footers

Every desktop modal and overlay header SHALL use a subtle upper-right `×` close icon button with an accessible close label and hover feedback instead of a filled header `Cancel` or `Close` button. While an in-flight direct merge or settings save blocks dismissal, the header `×` icon SHALL appear disabled and refuse activation. Confirmation and decision-submit modals SHALL place a secondary `Cancel` button beside the footer action.

#### Scenario: Utility modals use an upper-right close icon while confirmations pair footer Cancel with the primary action

- **WHEN** the user opens **Commands**, **Keyboard shortcuts**, **Settings**, **What's new**, **Notification Center**, or a confirmation modal (**Quit Riposte?**, **Stop session?**, **Start with Auto?**, **Confirm merge**, or an actionable **Hold** dialog)
- **THEN** each header displays a subtle `×` close icon button (32×32 on modals, 28×28 on the Notification Center popover) without a filled header `Cancel` or `Close` button, even when an exited terminal pane with its own `Close` link is mounted behind the modal
- **AND** confirmation and decision-submit modals align a secondary `Cancel` button beside the footer action, while an in-flight direct merge hides footer `Cancel` and disables the header `×` icon
