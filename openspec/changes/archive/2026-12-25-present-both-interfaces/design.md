# Design

## Context

The CLI release includes the terminal dashboard. The desktop app currently builds from the main branch and shares local data with the CLI.

## Goals / Non-Goals

Help readers recognize the same PR and decide where to work. Preserve release pins, URLs, terminal interactions, keyboard navigation, offline search and the two-page site.

## Decisions

Show the real native demo alongside the existing terminal simulation. Keep images local with light and dark versions. Point to a dedicated desktop chapter covering source builds, shared setup, the Finish selector, keyboard focus, Settings and session lifetime. Keep downloads scoped to the terminal and CLI.

## Risks / Trade-offs

A reader could mistake platform support for a desktop download. Name the interface at each setup entry point and test the distinction. Check small screens and the JavaScript-free reading path.
