# Catch me up evidence

These are captures of actual GPUI windows using offline demo fixtures. All people, conversations and messages are fictional. No Keybase account or user files were used.

All captures use this branch with a temporary data directory and the backend skipped (`ZBASE_BENCH_USE_DEMO=1 ZBASE_BENCH_SKIP_BACKEND=1`), choosing the scene with `ZBASE_DEMO_SCENE` and the theme with `ZBASE_DEMO_THEME`. Every scene except one uses a stand-in summarizer, so no request leaves the computer. `real-summary-light.jpg` is the one real request to Claude, made on the same fictional messages with `ZBASE_DEMO_CATCH_UP=live` and a key pasted into the demo's in-memory store. The shell screenshot API failed on this machine, so the windows were exported through computer use.

| File | Scene | What it shows |
|---|---|---|
| `confirm-light.jpg` | `catch-up-confirm`, light | The question before the first send in a conversation: how many messages, from how many people, since when, to which service, with "Don't ask again for this conversation" |
| `summary-light.jpg` | `catch-up`, light | The summary panel (stand-in summarizer): short bullets, "Summary by Claude. It may be wrong.", Summarize again |
| `real-summary-light.jpg` | `catch-up`, light, live | The same three missed messages summarized by Claude itself; the request addressed to the reader comes first |
| `caught-up-dark.jpg` | `catch-up-caught-up`, dark | A fully read conversation: "Nothing new since you last read", with Today, Yesterday and today, Last 50 messages |
| `failed-light.jpg` | `catch-up-failed`, light | The service could not be reached: the words and Try again |
| `no-key-light.jpg` | `catch-up-no-key`, light | Feature on, no key saved: "No key saved" with Open Preferences |
| `settings-light.jpg` | `preferences-catch-up`, light | Settings › Catch-up summaries with the switch on and a key saved (Paste, Check, Remove; only the last four characters shown) |
| `settings-no-key-light.jpg` | Open Preferences from the no-key panel, light | Settings opened at the Catch-up summaries section, no key saved |

`real-summary-light.jpg` was taken before the summary was asked for in plain text, which is why `-dark` still shows its code marks there.

## This version (Claude Code on your computer)

Taken 7 December 2026 on the same fictional messages, with `ZBASE_DEMO_CATCH_UP=live` and the person's own Claude Code 2.1.337, signed in with a Claude plan. No key was used. The pictures above that mention a key show the earlier version.

| File | Scene | What it shows |
|---|---|---|
| `m5-confirm-light.jpg` | `catch-up-confirm`, light, live | The question before the first send: how many messages from how many people since when, sent to Claude through Claude Code on this computer, under your own Claude account, its terms and its privacy settings |
| `m5-real-summary-light.jpg` | `catch-up`, light, live | The three missed messages summarized by the person's own Claude Code, plain text, the request addressed to the reader first, labelled "Summary by Claude Code. It may be wrong." |

## Time windows, TL;DR and the wider panel

Taken 7 December 2026 from the demo fixtures with the stand-in summarizer (no request leaves the computer).

| File | Scene | What it shows |
|---|---|---|
| `m6-menu-light.jpg` | `catch-up-menu`, light | The time-window menu: Since your last read, Last hour, Since last night, Last 24 hours, Custom range… |
| `m7-tldr-light.jpg` | `catch-up-tldr`, light | The TL;DR above the bullets, each with Copy, and the "Covers …" line |
| `m7-wide-dark.jpg` | `catch-up-pane-wide`, dark | The shared right-hand panel dragged wide, with the conversation list still visible |

## Questions about the messages, with optional web search

Taken 7 December 2026 from the demo fixtures with the stand-in summarizer and a stand-in answer (no request leaves the computer; the links are fictional).

| File | Scene | What it shows |
|---|---|---|
| `m8-search-light.jpg` | `catch-up-answer-search`, light | One answered question with search on: the "About the messages …" caption, Further reading with each link's host, the "Searched for" strip, Copy, and 1/10 |
| `m8-limit-dark.jpg` | `catch-up-question-limit`, dark | Ten questions asked in one opening: the box is gone and the panel says "10 questions reached. Close the panel to start over." |
| `m8-questions-off-light.jpg` | `catch-up-questions-off`, light | Questions off: no question box, only the hint pointing to Settings |
| `m8-settings-light.jpg` | `preferences-catch-up`, light | Settings › Catch-up summaries: "Ask questions about messages" and "Let Claude search the web for context", both off by default; search stays unavailable until questions are on |
