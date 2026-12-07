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
