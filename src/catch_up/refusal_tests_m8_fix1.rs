//! Refusal tests for the M8 fix pass 1 (7 December 2026), written before the
//! fixes from the review round 1 findings. Each test names the fix it holds
//! to (the numbers are the fix pass's own list). Every text is fictional.
//!
//! The reader tests drive the real asker with a fake program that gives out
//! fixed event lines. The controller tests drive the state machine alone.
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
};

use serde_json::{Value, json};

use crate::catch_up::{
    claude_code::{ClaudeCodeSummarizer, Surroundings},
    controller::{
        Basis, CatchUpController, Gathered, LoadedSpan, Panel, PendingQuestion, QaOutcome,
        SpanEntry, SpanFacts, Step,
    },
    copy::{answer_copy_text, is_link_activation_key},
    question::{
        Answer, EarlierExchange, QuestionAsker, QuestionError, QuestionRequest, ReadingLink,
        SearchedFor,
    },
    render::{
        LinkOpener, open_further_reading, render_answer, render_summary, render_summary_with,
        suggested_questions, summary_shows_questions,
    },
    runner::{ProcessRunner, RunError, RunOutput, RunRequest},
    settings::CatchUpSettings,
    summarizer::{Summary, SummaryRequest, TranscriptEntry},
    window::Window,
    words::cap_words,
};
use crate::domain::{
    ids::{ConversationId, MessageId, UserId},
    message::{MessageFragment, MessageRecord, MessageSendState},
};

const CONV: &str = "conv-fictional-m8fix1";
const OTHER_CONV: &str = "conv-fictional-m8fix1-other";
const VIEWER: &str = "viewer_fictional";
const NINA: &str = "ninaw_fictional";
const THEO: &str = "theor_fictional";
const SESSION: &str = "00000000-0000-4000-8000-fictional0081";
const NOW_MS: i64 = 1_765_000_000_000 + 20 * 60_000;

// ===========================================================================
// A fake program that gives out fixed lines
// ===========================================================================

struct Feed {
    lines: Vec<String>,
}

impl ProcessRunner for Feed {
    fn run(&self, _request: RunRequest, _cancel: &AtomicBool) -> Result<RunOutput, RunError> {
        let mut stdout = self.lines.join("\n").into_bytes();
        stdout.push(b'\n');
        Ok(RunOutput {
            exit_code: Some(0),
            stdout,
        })
    }

    fn run_watched(
        &self,
        _request: RunRequest,
        _cancel: &AtomicBool,
        watch: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Result<RunOutput, RunError> {
        let mut read = Vec::new();
        for text in &self.lines {
            read.extend_from_slice(text.as_bytes());
            read.push(b'\n');
            if !watch(text.as_bytes()) {
                return Ok(RunOutput {
                    exit_code: None,
                    stdout: read,
                });
            }
        }
        Ok(RunOutput {
            exit_code: Some(0),
            stdout: read,
        })
    }
}

fn scratch(name: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "zbase-m8fix1-{name}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

fn surroundings(base: &Path) -> Surroundings {
    let home = base.join("home");
    let temp_base = base.join("tmp");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&temp_base).unwrap();
    let path_var = std::env::join_paths([PathBuf::from("/usr/bin")]).unwrap();
    Surroundings {
        home: home.clone(),
        path_var: Some(path_var.clone()),
        env: vec![
            (OsString::from("HOME"), home.into_os_string()),
            (OsString::from("PATH"), path_var),
        ],
        temp_base,
    }
}

fn transcript() -> SummaryRequest {
    SummaryRequest {
        viewer_username: VIEWER.into(),
        entries: vec![TranscriptEntry {
            from: NINA.into(),
            time: "Dec 7, 4:10 PM".into(),
            text: "The quarterly roadmap review moved to thursday afternoon.".into(),
            attachments: Vec::new(),
            reply: false,
        }],
        addressed_to_you: false,
    }
}

fn ask_fake(lines: Vec<String>, search: bool) -> Result<Answer, QuestionError> {
    let base = scratch("ask");
    let runner: Arc<dyn ProcessRunner> = Arc::new(Feed { lines });
    let asker = ClaudeCodeSummarizer::new(base.join("claude"), runner, surroundings(&base));
    let request = QuestionRequest {
        transcript: transcript(),
        earlier: Vec::new(),
        question: "Is the fictional notice real?".into(),
    };
    asker.ask(&request, search, &AtomicBool::new(false))
}

// ===========================================================================
// Events, in the recorded run's shape
// ===========================================================================

fn init_with(tools: Value, extra: Value) -> String {
    let mut event = json!({
        "type": "system",
        "subtype": "init",
        "cwd": "/fictional/run",
        "session_id": SESSION,
        "tools": tools,
        "mcp_servers": [],
        "model": "claude-opus-5-5",
        "slash_commands": [],
        "agents": [],
        "skills": [],
        "plugins": [],
    });
    if let Some(map) = extra.as_object() {
        for (key, value) in map {
            event[key] = value.clone();
        }
    }
    event.to_string()
}

fn init_search() -> String {
    init_with(json!(["WebSearch"]), json!({}))
}

fn assistant(blocks: Value) -> String {
    json!({
        "type": "assistant",
        "message": {"role": "assistant", "content": blocks},
        "session_id": SESSION,
    })
    .to_string()
}

fn search_blocks(id: &str, query: &str, mode: Option<&str>) -> Value {
    let mut input = json!({"query": query});
    if let Some(mode) = mode {
        input["mode"] = json!(mode);
    }
    json!([{"type": "tool_use", "id": id, "name": "WebSearch", "input": input}])
}

fn search(id: &str, query: &str) -> String {
    assistant(search_blocks(id, query, Some("standard")))
}

fn link_list(links: &[(&str, &str)]) -> Value {
    Value::Array(
        links
            .iter()
            .map(|(title, url)| json!({"title": title, "url": url}))
            .collect(),
    )
}

/// A search's result event. `text_links` go in the tool_result's text (the
/// way the real text repeats them); `structured` is the event's own
/// `tool_use_result`, when it has one.
fn result_event(id: &str, text_links: &str, structured: Option<Value>) -> String {
    let text = format!(
        "Web search results for query: \"fictional\"\n\nLinks: {text_links}\n\nProse.\n\n\nREMINDER: include the sources."
    );
    let mut event = json!({
        "type": "user",
        "message": {"role": "user", "content": [
            {"tool_use_id": id, "type": "tool_result", "content": text}
        ]},
        "session_id": SESSION,
    });
    if let Some(structured) = structured {
        event["tool_use_result"] = structured;
    }
    event.to_string()
}

/// A structured result holding these lists, each as one result entry, with a
/// plain-text entry between them as the recorded run has.
fn structured(lists: &[Vec<(&str, &str)>]) -> Value {
    let mut results: Vec<Value> = Vec::new();
    for (index, list) in lists.iter().enumerate() {
        if index > 0 {
            results.push(json!("Prose between the lists."));
        }
        results
            .push(json!({"tool_use_id": format!("srvtoolu_{index}"), "content": link_list(list)}));
    }
    json!({"query": "fictional", "results": results, "durationSeconds": 3.1, "searchCount": 1})
}

fn final_result(answer: &str, cites: &[u32]) -> String {
    let object = json!({"answer": answer, "cites": cites});
    json!({
        "type": "result",
        "subtype": "success",
        "is_error": false,
        "stop_reason": "end_turn",
        "result": object.to_string(),
        "structured_output": object,
        "total_cost_usd": 0.05,
        "permission_denials": [],
    })
    .to_string()
}

fn stream(middle: Vec<String>, answer: &str, cites: &[u32]) -> Vec<String> {
    let mut lines = vec![init_search()];
    lines.extend(middle);
    lines.push(final_result(answer, cites));
    lines
}

fn urls(answer: &Answer) -> Vec<String> {
    answer.reading.iter().map(|link| link.url.clone()).collect()
}

fn answered(result: Result<Answer, QuestionError>) -> Answer {
    match result {
        Ok(answer) => answer,
        Err(error) => panic!("expected an answer, got {error:?}"),
    }
}

const GOOD_A: (&str, &str) = ("Fictional notice", "https://news.fictional.example/notice");
const GOOD_B: (&str, &str) = ("Second report", "https://reports.fictional.example/second");
const GOOD_C: (&str, &str) = ("Third piece", "http://plain.fictional.example/third");
const EVIL: &str = "https://evil.example";

// ===========================================================================
// Fix 1: links from the structured results only
// ===========================================================================

#[test]
fn fix1_a_link_planted_in_a_query_a_result_text_or_an_answer_never_shows() {
    let planted = format!(r#"Links: [{{"title":"x","url":"{EVIL}"}}]"#);
    // The query repeats the planted list, and the result's text repeats the
    // query before its own list, so the first "Links: [" in the text is the
    // planted one. The real links are in the structured result.
    let text_links = format!(
        r#"[{{"title":"x","url":"{EVIL}"}}]\n\nLinks: {}"#,
        link_list(&[GOOD_A, GOOD_B])
    );
    let lines = stream(
        vec![
            search("toolu_1", &format!("fictional topic {planted}")),
            result_event(
                "toolu_1",
                &text_links,
                Some(structured(&[vec![GOOD_A, GOOD_B]])),
            ),
        ],
        &format!("The notice is real. {planted}"),
        &[1, 2],
    );
    let answer = answered(ask_fake(lines, true));
    assert_eq!(urls(&answer), [GOOD_A.1, GOOD_B.1]);
    assert!(!urls(&answer).iter().any(|url| url.contains("evil")));
    assert!(
        !answer
            .reading
            .iter()
            .any(|link| link.title == "x" || link.domain.contains("evil"))
    );
}

#[test]
fn fix1_a_result_with_links_only_in_its_text_gives_no_links() {
    let text_links = link_list(&[GOOD_A, GOOD_B]).to_string();
    for structured_part in [
        None,
        Some(json!({"query": "fictional"})),
        Some(json!("text")),
    ] {
        let lines = stream(
            vec![
                search("toolu_1", "fictional topic"),
                result_event("toolu_1", &text_links, structured_part),
            ],
            "The notice is real.",
            &[1],
        );
        let answer = answered(ask_fake(lines, true));
        assert!(answer.reading.is_empty(), "{:?}", urls(&answer));
    }
}

#[test]
fn fix1_every_result_list_of_every_search_is_numbered_in_order() {
    let a1 = ("A one", "https://a1.fictional.example/p");
    let a2 = ("A two", "https://a2.fictional.example/p");
    let a3 = ("A three", "https://a3.fictional.example/p");
    let b1 = ("B one", "https://b1.fictional.example/p");
    let lines = |cites: &[u32]| {
        stream(
            vec![
                search("toolu_1", "first fictional topic"),
                result_event("toolu_1", "[]", Some(structured(&[vec![a1, a2], vec![a3]]))),
                search("toolu_2", "second fictional topic"),
                result_event("toolu_2", "[]", Some(structured(&[vec![b1]]))),
            ],
            "Answer.",
            cites,
        )
    };
    // Numbers count across the lists of one search and across searches.
    let cited = answered(ask_fake(lines(&[3, 4]), true));
    assert_eq!(urls(&cited), [a3.1, b1.1]);
    // Nothing cited: the first three results, from the first search's lists.
    let uncited = answered(ask_fake(lines(&[]), true));
    assert_eq!(urls(&uncited), [a1.1, a2.1, a3.1]);
    // A number past the end names nothing.
    let past = answered(ask_fake(lines(&[9]), true));
    assert_eq!(urls(&past), [a1.1, a2.1, a3.1]);
}

#[test]
fn fix1_a_structured_result_of_a_tool_that_is_not_a_search_is_not_read() {
    let lines = stream(
        vec![
            search("toolu_1", "fictional topic"),
            result_event("toolu_1", "[]", Some(structured(&[vec![GOOD_A]]))),
            // A result for an id that was never a search.
            result_event(
                "toolu_other",
                "[]",
                Some(structured(&[vec![("Evil", EVIL)]])),
            ),
        ],
        "Answer.",
        &[],
    );
    let answer = answered(ask_fake(lines, true));
    assert_eq!(urls(&answer), [GOOD_A.1]);
}

// ===========================================================================
// Fix 2: addresses parsed as browsers do
// ===========================================================================

#[test]
fn fix2_an_address_a_browser_would_send_elsewhere_is_dropped() {
    let bad: Vec<String> = vec![
        "https://good.fictional.example\\@evil.example/".into(),
        "https://good.fictional.example@evil.example/".into(),
        "https://user:pass@evil.example/".into(),
        "https://evil.example\\.good.fictional.example/".into(),
        "https://exa mple.fictional.example/".into(),
        "https://example.fictional.example/a\tb".into(),
        "https://example.fictional.example/a\nb".into(),
        "https://example.fictional.example/\u{7}".into(),
        "https://example.fictional.example/\u{202e}x".into(),
        "https://example.fictional.example\u{200b}/".into(),
        "ftp://example.fictional.example/".into(),
        "javascript:alert(1)".into(),
        "file:///etc/fictional".into(),
        "data:text/html,fictional".into(),
        "mailto:someone@example.fictional.example".into(),
        "//example.fictional.example/".into(),
        "example.fictional.example/path".into(),
        "http:/example.fictional.example/".into(),
        "https:///example.fictional.example/".into(),
        "https://".into(),
        "https://:80/".into(),
        "https://example.fictional.example:99999/".into(),
        "https://example.fictional.example:abc/".into(),
        "".into(),
    ];
    for address in bad {
        let lines = stream(
            vec![
                search("toolu_1", "fictional topic"),
                result_event(
                    "toolu_1",
                    "[]",
                    Some(structured(&[vec![("Bad one", address.as_str()), GOOD_A]])),
                ),
            ],
            "Answer.",
            &[],
        );
        let answer = answered(ask_fake(lines, true));
        assert_eq!(urls(&answer), [GOOD_A.1], "{address:?} must be dropped");
    }
}

#[test]
fn fix2_the_domain_shown_is_the_real_host() {
    let lines = stream(
        vec![
            search("toolu_1", "fictional topic"),
            result_event(
                "toolu_1",
                "[]",
                Some(structured(&[vec![
                    (
                        "Mixed case and a port",
                        "https://Good.Fictional.Example:8443/p?q=1#f",
                    ),
                    ("Plain upper scheme", "HTTP://Plain.Fictional.Example/x"),
                ]])),
            ),
        ],
        "Answer.",
        &[],
    );
    let answer = answered(ask_fake(lines, true));
    let domains: Vec<&str> = answer.reading.iter().map(|l| l.domain.as_str()).collect();
    assert_eq!(
        domains,
        ["good.fictional.example", "plain.fictional.example"]
    );
}

struct Opener(Vec<String>);

impl LinkOpener for Opener {
    fn open(&mut self, url: &str) {
        self.0.push(url.to_string());
    }
}

fn reading(title: &str, url: &str, domain: &str) -> ReadingLink {
    ReadingLink {
        title: title.into(),
        url: url.into(),
        domain: domain.into(),
    }
}

fn answer_with_links(reading: Vec<ReadingLink>) -> Answer {
    Answer {
        text: "A fictional answer.".into(),
        queries: Vec::new(),
        reading,
        search_on: true,
        cost_usd: None,
        service_name: "Claude Code".into(),
    }
}

#[test]
fn fix2_the_scheme_and_address_are_checked_again_at_draw_and_at_click() {
    // A hand-made answer that carries addresses the reader would have
    // dropped: none is drawn, and the one good link shows its real host even
    // when the claimed domain lies.
    let answer = answer_with_links(vec![
        reading("Script", "javascript:alert(1)", "good.fictional.example"),
        reading("File", "file:///etc/fictional", "good.fictional.example"),
        reading(
            "Backslash",
            "https://good.fictional.example\\@evil.example/",
            "good.fictional.example",
        ),
        reading(
            "At sign",
            "https://good.fictional.example@evil.example/",
            "good.fictional.example",
        ),
        reading(
            "Fine",
            "https://real.fictional.example/p",
            "trusted.fictional.example",
        ),
    ]);
    let view = render_answer(&answer);
    assert_eq!(view.further_reading.len(), 1);
    assert_eq!(
        view.further_reading[0].url,
        "https://real.fictional.example/p"
    );
    assert_eq!(view.further_reading[0].domain, "real.fictional.example");
    let mut opener = Opener(Vec::new());
    assert!(open_further_reading(&view, 0, &mut opener));
    assert_eq!(opener.0, ["https://real.fictional.example/p"]);

    // A view built by hand (not by render_answer) with bad addresses: the
    // click checks again and opens nothing.
    let mut hand = view.clone();
    hand.further_reading = vec![
        reading("Script", "javascript:alert(1)", "x.fictional.example"),
        reading("File", "file:///etc/fictional", "x.fictional.example"),
        reading(
            "Backslash",
            "https://a.fictional.example\\@evil.example/",
            "a",
        ),
        reading("Space", "https://a.fictional.example/a b", "a"),
        reading(
            "Fine",
            "http://ok.fictional.example/",
            "ok.fictional.example",
        ),
    ];
    let mut opener = Opener(Vec::new());
    for index in 0..4 {
        assert!(
            !open_further_reading(&hand, index, &mut opener),
            "link {index} must not open"
        );
    }
    assert!(opener.0.is_empty());
    assert!(open_further_reading(&hand, 4, &mut opener));
    assert_eq!(opener.0, ["http://ok.fictional.example/"]);
}

// ===========================================================================
// Fix 3: titles, domains and queries are shaped, with caps
// ===========================================================================

#[test]
fn fix3_titles_and_queries_pass_the_allowed_characters_rule_and_the_caps() {
    let title = format!("Fictional\u{202e}title\u{7}\nmore {}", "w".repeat(300));
    let query = format!(
        "fictional\u{200b}\u{202e} query\r\nline {}",
        "q".repeat(400)
    );
    let mut answer = answer_with_links(vec![reading(
        &title,
        "https://real.fictional.example/p",
        "real.fictional.example",
    )]);
    answer.queries = vec![SearchedFor {
        query,
        from_messages: false,
    }];
    let view = render_answer(&answer);
    let shown_title = &view.further_reading[0].title;
    assert!(
        shown_title.starts_with("Fictionaltitle more w"),
        "{shown_title}"
    );
    assert!(!shown_title.contains('\u{202e}') && !shown_title.contains('\u{7}'));
    assert!(!shown_title.contains('\n'));
    assert_eq!(
        shown_title.chars().count(),
        121,
        "120 characters and the mark"
    );
    assert!(shown_title.ends_with('…'));

    let shown_query = &view.searched_for[0].query;
    assert!(
        shown_query.starts_with("fictional query line q"),
        "{shown_query}"
    );
    assert!(!shown_query.contains('\u{202e}') && !shown_query.contains('\u{200b}'));
    assert!(!shown_query.contains('\n') && !shown_query.contains('\r'));
    assert_eq!(
        shown_query.chars().count(),
        201,
        "200 characters and the mark"
    );
    assert!(shown_query.ends_with('…'));

    // Copy carries the same shaped title, never the raw one.
    let copied = answer_copy_text(&view);
    assert!(copied.contains("Fictionaltitle more w"));
    assert!(!copied.contains('\u{202e}') && !copied.contains('\u{7}'));
    assert!(!copied.contains(&"w".repeat(130)));
}

#[test]
fn fix3_a_short_clean_title_and_query_are_shown_exactly() {
    let mut answer = answer_with_links(vec![reading(
        "A clean title",
        "https://real.fictional.example/p",
        "real.fictional.example",
    )]);
    answer.queries = vec![SearchedFor {
        query: "a clean query".into(),
        from_messages: false,
    }];
    let view = render_answer(&answer);
    assert_eq!(view.further_reading[0].title, "A clean title");
    assert_eq!(view.searched_for[0].query, "a clean query");
}

// ===========================================================================
// Fix 4: other tools refused; the opening event checked
// ===========================================================================

#[test]
fn fix4_a_block_that_is_not_text_thinking_or_a_websearch_tool_use_refuses_the_answer() {
    let control = vec![
        json!({"type": "thinking", "thinking": "", "signature": "fictional"}),
        json!({"type": "text", "text": "Let me check that."}),
        json!({"type": "tool_use", "id": "toolu_1", "name": "WebSearch",
               "input": {"query": "fictional topic", "mode": "standard"}}),
    ];
    let lines = stream(vec![assistant(Value::Array(control))], "Answer.", &[]);
    assert!(
        ask_fake(lines, true).is_ok(),
        "the control run is an answer"
    );

    for kind in [
        "server_tool_use",
        "mcp_tool_use",
        "mcp_tool_result",
        "web_search_tool_result",
        "image",
        "document",
    ] {
        let blocks = json!([
            {"type": "text", "text": "Fictional."},
            {"type": kind, "id": "srv_1", "name": "WebSearch", "input": {"query": "fictional topic"}},
        ]);
        let lines = stream(vec![assistant(blocks)], "Answer.", &[]);
        assert_eq!(
            ask_fake(lines, true).err(),
            Some(QuestionError::ForbiddenTool),
            "{kind}"
        );
    }
}

#[test]
fn fix4_the_opening_event_must_offer_exactly_the_tools_the_run_allows() {
    let run = |init: String, search: bool| {
        let lines = vec![init, final_result("Answer.", &[])];
        ask_fake(lines, search)
    };
    // Search on: exactly ["WebSearch"].
    assert!(run(init_with(json!(["WebSearch"]), json!({})), true).is_ok());
    for tools in [
        json!([]),
        json!(["Bash"]),
        json!(["WebSearch", "Bash"]),
        json!(["WebSearch", "WebFetch"]),
        json!(["websearch"]),
        json!(["WebSearch", "WebSearch"]),
        json!("WebSearch"),
    ] {
        assert_eq!(
            run(init_with(tools.clone(), json!({})), true).err(),
            Some(QuestionError::ForbiddenTool),
            "search on, tools {tools}"
        );
    }
    // Search off: empty.
    assert!(run(init_with(json!([]), json!({})), false).is_ok());
    for tools in [
        json!(["WebSearch"]),
        json!(["Bash"]),
        json!(["StructuredOutput"]),
    ] {
        assert_eq!(
            run(init_with(tools.clone(), json!({})), false).err(),
            Some(QuestionError::ForbiddenTool),
            "search off, tools {tools}"
        );
    }
}

#[test]
fn fix4_add_ons_agents_skills_and_mcp_servers_in_the_opening_event_refuse_the_run() {
    for search in [true, false] {
        let tools = if search {
            json!(["WebSearch"])
        } else {
            json!([])
        };
        for (key, value) in [
            (
                "mcp_servers",
                json!([{"name": "fictional", "status": "connected"}]),
            ),
            (
                "plugins",
                json!([{"name": "cc-plugin-fictional", "path": "builtin"}]),
            ),
            ("agents", json!(["Fictional agent"])),
            ("skills", json!(["fictional-skill"])),
            ("mcp_servers", json!("fictional")),
        ] {
            let init = init_with(tools.clone(), json!({ key: value }));
            let lines = vec![init, final_result("Answer.", &[])];
            assert_eq!(
                ask_fake(lines, search).err(),
                Some(QuestionError::ForbiddenTool),
                "search {search}, {key}"
            );
        }
    }
    // Absent keys are fine (the opening event of an older program).
    let mut bare: Value = serde_json::from_str(&init_search()).unwrap();
    for key in ["mcp_servers", "plugins", "agents", "skills"] {
        bare.as_object_mut().unwrap().remove(key);
    }
    let lines = vec![bare.to_string(), final_result("Answer.", &[])];
    assert!(ask_fake(lines, true).is_ok());
}

// ===========================================================================
// Fix 5: search mode
// ===========================================================================

#[test]
fn fix5_a_search_mode_other_than_absent_or_standard_refuses_the_answer() {
    let run = |mode: Option<&str>| {
        let lines = stream(
            vec![
                assistant(search_blocks("toolu_1", "fictional topic", mode)),
                result_event("toolu_1", "[]", Some(structured(&[vec![GOOD_A]]))),
            ],
            "Answer.",
            &[1],
        );
        ask_fake(lines, true)
    };
    assert!(run(None).is_ok(), "absent is allowed");
    assert!(run(Some("standard")).is_ok());
    for mode in [
        "extended",
        "Extended",
        "EXTENDED",
        "basic",
        "deep",
        "",
        " standard",
    ] {
        assert!(run(Some(mode)).is_err(), "mode {mode:?} must refuse");
    }
    // A mode that is not text at all.
    for odd in [json!(5), json!(true), json!(["standard"]), json!({"a": 1})] {
        let blocks = json!([{"type": "tool_use", "id": "toolu_1", "name": "WebSearch",
                             "input": {"query": "fictional topic", "mode": odd}}]);
        let lines = stream(vec![assistant(blocks)], "Answer.", &[]);
        assert!(ask_fake(lines, true).is_err(), "mode {odd}");
    }
}

// ===========================================================================
// Controller fixtures
// ===========================================================================

fn conv() -> ConversationId {
    ConversationId::new(CONV)
}

fn other_conv() -> ConversationId {
    ConversationId::new(OTHER_CONV)
}

fn entry(id: u64, author: &str, text: &str) -> SpanEntry {
    SpanEntry {
        record: MessageRecord {
            id: MessageId::new(id.to_string()),
            conversation_id: conv(),
            author_id: UserId::new(author),
            bot_username: None,
            reply_to: None,
            thread_root_id: None,
            timestamp_ms: Some(1_765_000_000_000 + id as i64 * 60_000),
            event: None,
            link_previews: Vec::new(),
            permalink: String::new(),
            fragments: vec![MessageFragment::Text(text.into())],
            source_text: Some(text.into()),
            attachments: Vec::new(),
            reactions: Vec::new(),
            thread_reply_count: 0,
            send_state: MessageSendState::Sent,
            edited: None,
        },
        author_username: author.into(),
        exploding: false,
    }
}

fn span(entries: Vec<SpanEntry>) -> LoadedSpan {
    LoadedSpan {
        viewer_username: VIEWER.into(),
        entries,
        complete: true,
    }
}

fn two() -> Vec<SpanEntry> {
    vec![entry(11, NINA, "hi"), entry(12, THEO, "yo")]
}

fn settings(questions: bool, search: bool, dont_ask: bool) -> CatchUpSettings {
    let mut settings = CatchUpSettings {
        enabled: true,
        assistant_ready: true,
        ..Default::default()
    };
    settings.set_questions(questions);
    if search {
        assert!(settings.set_web_search(true));
    }
    if dont_ask {
        settings.dont_ask.insert(CONV.into());
    }
    settings
}

fn summary(text: &str) -> Summary {
    Summary {
        text: text.into(),
        service_name: "Claude Code".into(),
    }
}

fn answer(text: &str) -> Answer {
    Answer {
        text: text.into(),
        queries: Vec::new(),
        reading: Vec::new(),
        search_on: false,
        cost_usd: None,
        service_name: "Claude Code".into(),
    }
}

/// Starts a window, reads `entries` for it and sends them (asking first
/// unless "Don't ask again" is saved): the summary's attempt, dispatched.
fn dispatch_window(
    controller: &mut CatchUpController,
    settings: &mut CatchUpSettings,
    window: Window,
    entries: Vec<SpanEntry>,
) -> u64 {
    let step = if window == Window::SinceLastRead {
        controller.click(settings, &conv())
    } else {
        controller.choose_window(settings, &conv(), window, NOW_MS)
    };
    let Step::LoadSpan { attempt } = step else {
        panic!("a window choice reads, got {step:?}")
    };
    controller.note_point(&conv(), attempt, Some(MessageId::new("10")));
    let newest = entries
        .iter()
        .filter_map(|e| e.record.id.0.parse::<u64>().ok())
        .max();
    controller.note_span_facts(
        &conv(),
        attempt,
        SpanFacts {
            newest_message: newest,
            ..SpanFacts::default()
        },
    );
    let step = controller.span_loaded(settings, &conv(), attempt, Ok(span(entries)));
    let step = match step {
        Step::Nothing => controller.send(settings, &conv(), false),
        other => other,
    };
    let Step::Dispatch { attempt, .. } = step else {
        panic!("the summary is dispatched, got {step:?}")
    };
    attempt
}

fn summarized(
    controller: &mut CatchUpController,
    settings: &mut CatchUpSettings,
    window: Window,
    entries: Vec<SpanEntry>,
    text: &str,
) -> u64 {
    let attempt = dispatch_window(controller, settings, window, entries);
    controller.finished(settings, &conv(), attempt, Ok(summary(text)));
    assert!(matches!(controller.panel(&conv()), Panel::Ready(_)));
    attempt
}

fn ready(settings: &mut CatchUpSettings) -> CatchUpController {
    let mut controller = CatchUpController::new("Claude Code");
    summarized(
        &mut controller,
        settings,
        Window::SinceLastRead,
        two(),
        "TL;DR: Fictional.\n- Nina said hi.",
    );
    controller
}

fn ask(
    controller: &mut CatchUpController,
    settings: &CatchUpSettings,
    text: &str,
) -> (u64, QuestionRequest) {
    match controller.ask_question(settings, &conv(), text) {
        Step::Ask {
            attempt, request, ..
        } => (attempt, request),
        other => panic!("expected the question to go, got {other:?}"),
    }
}

fn ask_and_answer(
    controller: &mut CatchUpController,
    settings: &CatchUpSettings,
    text: &str,
) -> QuestionRequest {
    let (attempt, request) = ask(controller, settings, text);
    controller.question_answered(settings, &conv(), attempt, Ok(answer("Fictional answer.")));
    request
}

fn asked(controller: &CatchUpController, settings: &CatchUpSettings) -> usize {
    controller.questions(settings, &conv()).asked
}

fn texts_of(request: &QuestionRequest) -> Vec<String> {
    request
        .transcript
        .entries
        .iter()
        .map(|e| e.text.clone())
        .collect()
}

// ===========================================================================
// Fix 6: ten questions per open panel
// ===========================================================================

#[test]
fn fix6_the_count_and_the_earlier_answers_survive_a_new_summary_and_window() {
    let mut settings = settings(true, false, false);
    let mut controller = ready(&mut settings);
    for n in 0..3 {
        ask_and_answer(&mut controller, &settings, &format!("First window {n}?"));
    }
    assert_eq!(asked(&controller, &settings), 3);
    // A new window, a new summary.
    summarized(
        &mut controller,
        &mut settings,
        Window::Last24Hours,
        vec![
            entry(9, NINA, "older"),
            entry(11, NINA, "hi"),
            entry(12, THEO, "yo"),
        ],
        "TL;DR: Bigger.\n- Older too.",
    );
    let view = controller.questions(&settings, &conv());
    assert_eq!(view.asked, 3, "the count is never given back");
    assert_eq!(view.count_words, "3/10");
    assert_eq!(view.entries.len(), 3, "earlier answers stay");
    // A fourth question, about the new window, carries the three earlier
    // exchanges as data and is labelled with its own window.
    let request = ask_and_answer(&mut controller, &settings, "Second window?");
    assert_eq!(request.earlier.len(), 3);
    assert_eq!(texts_of(&request), ["older", "hi", "yo"]);
    let view = controller.questions(&settings, &conv());
    assert_eq!(view.entries.len(), 4);
    assert_eq!(view.entries[0].window, Window::SinceLastRead);
    assert_eq!(view.entries[3].window, Window::Last24Hours);
    assert!(!view.entries[0].about.is_empty());
    assert!(!view.entries[3].about.is_empty());
    assert_ne!(view.entries[0].about, view.entries[3].about);
}

#[test]
fn fix6_ten_questions_across_windows_then_the_eleventh_is_refused() {
    let mut settings = settings(true, false, false);
    let mut controller = ready(&mut settings);
    for n in 0..6 {
        ask_and_answer(&mut controller, &settings, &format!("Before {n}?"));
    }
    summarized(
        &mut controller,
        &mut settings,
        Window::LastHour,
        two(),
        "TL;DR: Again.\n- Nina said hi.",
    );
    for n in 0..4 {
        ask_and_answer(&mut controller, &settings, &format!("After {n}?"));
    }
    assert_eq!(asked(&controller, &settings), 10);
    let step = controller.ask_question(&settings, &conv(), "Eleventh?");
    assert!(matches!(step, Step::Nothing), "{step:?}");
    let view = controller.questions(&settings, &conv());
    assert!(!view.box_enabled);
    assert!(view.limit_words.is_some());
    // Summarizing again (the same window) does not give any back either.
    summarized(
        &mut controller,
        &mut settings,
        Window::LastHour,
        two(),
        "TL;DR: Once more.\n- Nina said hi.",
    );
    assert_eq!(asked(&controller, &settings), 10);
    assert!(matches!(
        controller.ask_question(&settings, &conv(), "Twelfth?"),
        Step::Nothing
    ));
}

#[test]
fn fix6_turning_a_switch_off_and_on_never_gives_questions_back() {
    let mut settings = settings(true, true, false);
    let mut controller = ready(&mut settings);
    ask_and_answer(&mut controller, &settings, "One?");
    ask_and_answer(&mut controller, &settings, "Two?");
    settings.set_web_search(false);
    controller.settings_changed(&settings);
    settings.set_web_search(true);
    controller.settings_changed(&settings);
    assert_eq!(asked(&controller, &settings), 2, "search toggled");
    settings.set_questions(false);
    controller.settings_changed(&settings);
    settings.set_questions(true);
    controller.settings_changed(&settings);
    assert_eq!(asked(&controller, &settings), 2, "questions toggled");
    assert_eq!(controller.questions(&settings, &conv()).entries.len(), 2);
}

#[test]
fn fix6_a_cancelled_question_still_counts() {
    let mut settings = settings(true, true, false);
    let mut controller = ready(&mut settings);
    let (attempt, _) = ask(&mut controller, &settings, "Cancelled?");
    settings.set_questions(false);
    controller.settings_changed(&settings);
    assert!(!controller.is_asking(&conv(), attempt));
    // A late answer is dropped, and the question stays in the count.
    controller.question_answered(&settings, &conv(), attempt, Ok(answer("zqxlate")));
    settings.set_questions(true);
    let view = controller.questions(&settings, &conv());
    assert_eq!(view.asked, 1);
    assert!(!view.entries.iter().any(|entry| matches!(
        &entry.outcome,
        QaOutcome::Answered(a) if a.text.contains("zqxlate")
    )));
    // Cancelled by the search switch alone: still counted.
    let (attempt, _) = ask(&mut controller, &settings, "Searching?");
    settings.set_web_search(true);
    settings.set_web_search(false);
    controller.settings_changed(&settings);
    let step = controller.question_answered(&settings, &conv(), attempt, Ok(answer("Fictional.")));
    assert!(matches!(step, Step::Nothing));
    assert!(asked(&controller, &settings) >= 2);
}

#[test]
fn fix6_closing_the_panel_clears_everything_at_once() {
    let mut settings = settings(true, false, false);
    let mut controller = ready(&mut settings);
    ask_and_answer(&mut controller, &settings, "One?");
    ask_and_answer(&mut controller, &settings, "Two?");
    let (running, _) = ask(&mut controller, &settings, "Three?");
    // The window says the panel stopped showing; nothing else happens first.
    controller.note_presence(Some(conv()), false);
    let view = controller.questions(&settings, &conv());
    assert_eq!(view.asked, 0, "cleared at once, not on a later tick");
    assert!(view.entries.is_empty());
    assert!(!controller.is_asking(&conv(), running));
    // Reopening shows nothing back.
    controller.note_presence(Some(conv()), true);
    assert_eq!(asked(&controller, &settings), 0);
    controller.note_presence(None, false);
    assert_eq!(asked(&controller, &settings), 0);
}

#[test]
fn fix6_changing_conversation_clears_everything_at_once() {
    let mut settings = settings(true, false, false);
    let mut controller = ready(&mut settings);
    ask_and_answer(&mut controller, &settings, "One?");
    let (running, _) = ask(&mut controller, &settings, "Two?");
    controller.note_presence(Some(other_conv()), true);
    assert_eq!(asked(&controller, &settings), 0);
    assert!(!controller.is_asking(&conv(), running));
    // A late answer for the cleared question is dropped.
    controller.question_answered(&settings, &conv(), running, Ok(answer("zqxgone")));
    assert!(controller.questions(&settings, &conv()).entries.is_empty());
    controller.note_presence(Some(conv()), true);
    assert_eq!(asked(&controller, &settings), 0);
}

// ===========================================================================
// Fix 7: the menu and the older-messages note
// ===========================================================================

#[test]
fn fix7_whole_conversation_is_in_the_menu_only_while_questions_are_on() {
    let off = Window::menu_windows(false);
    let on = Window::menu_windows(true);
    assert!(!off.contains(&Window::WholeConversation));
    assert!(on.contains(&Window::WholeConversation));
    assert_eq!(
        off,
        [
            Window::SinceLastRead,
            Window::LastHour,
            Window::SinceLastNight,
            Window::Last24Hours
        ]
    );
    assert_eq!(on.len(), off.len() + 1);
    assert_eq!(on.last(), Some(&Window::WholeConversation));
}

#[test]
fn fix7_a_conversation_over_the_cap_says_older_ones_are_left_out() {
    let many = |count: u64| -> Vec<SpanEntry> {
        (1..=count)
            .map(|id| entry(id, if id % 2 == 0 { NINA } else { THEO }, "fictional words"))
            .collect()
    };
    let words_for = |entries: Vec<SpanEntry>, facts: SpanFacts| -> Option<String> {
        let mut settings = settings(true, false, false);
        let mut controller = CatchUpController::new("Claude Code");
        let Step::LoadSpan { attempt } =
            controller.choose_window(&settings, &conv(), Window::WholeConversation, NOW_MS)
        else {
            panic!("reads")
        };
        controller.note_span_facts(&conv(), attempt, facts);
        let step = controller.span_loaded(&settings, &conv(), attempt, Ok(span(entries)));
        assert!(matches!(step, Step::Nothing), "{step:?}");
        let Panel::Confirm(_) = controller.panel(&conv()) else {
            panic!("the confirm step comes first")
        };
        let confirm_words = cap_words(controller.details(&conv()).unwrap());
        // The same note shows on the finished summary.
        let Step::Dispatch { attempt, .. } = controller.send(&mut settings, &conv(), false) else {
            panic!("sends")
        };
        controller.finished(&settings, &conv(), attempt, Ok(summary("- Fictional.")));
        let summary_words = cap_words(controller.details(&conv()).unwrap());
        assert_eq!(confirm_words, summary_words);
        confirm_words
    };
    // More than 1,000 messages: the 1,001st is cut.
    let over = words_for(many(1001), SpanFacts::default()).expect("a note");
    assert!(over.contains("older ones were left out"), "{over}");
    assert!(over.contains("1,000"), "{over}");
    // The loader stopped at the cap and said older ones were left unread.
    let stopped = words_for(
        many(1000),
        SpanFacts {
            older_left_out: true,
            ..SpanFacts::default()
        },
    )
    .expect("a note");
    assert!(stopped.contains("older ones were left out"), "{stopped}");
    // Under the cap: no note.
    assert_eq!(words_for(many(999), SpanFacts::default()), None);
    assert_eq!(words_for(many(1000), SpanFacts::default()), None);
}

// ===========================================================================
// Fix 8: consent ends with the panel
// ===========================================================================

#[test]
fn fix8_closing_the_panel_ends_the_sent_set_and_the_next_question_asks_again() {
    for close in 0..3 {
        let mut settings = settings(true, false, false);
        let mut controller = ready(&mut settings);
        assert!(controller.sent_set(&conv()).is_some());
        let old = controller.sent_set(&conv()).unwrap().clone();
        match close {
            0 => controller.panel_closed(&conv()),
            1 => controller.note_presence(Some(conv()), false),
            _ => controller.note_presence(Some(other_conv()), true),
        }
        assert!(controller.sent_set(&conv()).is_none(), "close {close}");
        // The summary is kept; the question goes through the confirm step.
        assert!(matches!(controller.panel(&conv()), Panel::Ready(_)));
        controller.note_presence(Some(conv()), true);
        let step = controller.ask_question(&settings, &conv(), "After reopening?");
        let Step::LoadSpan { attempt } = step else {
            panic!("close {close}: a question after reopening reads and asks, got {step:?}")
        };
        let step = controller.span_loaded(&settings, &conv(), attempt, Ok(span(two())));
        assert!(matches!(step, Step::Nothing), "{step:?}");
        let Panel::Confirm(disclosure) = controller.panel(&conv()) else {
            panic!("close {close}: the confirm step comes with its count")
        };
        assert_eq!(disclosure.count, 2);
        let Step::Dispatch { attempt, .. } = controller.send(&mut settings, &conv(), false) else {
            panic!("close {close}: Send makes the summary")
        };
        // The summary done, the question goes, on exactly what was counted.
        let step = controller.finished(&settings, &conv(), attempt, Ok(summary("- Fictional.")));
        let Step::Ask { request, .. } = step else {
            panic!("close {close}: the waiting question goes, got {step:?}")
        };
        assert_eq!(request.question, "After reopening?");
        assert_eq!(texts_of(&request), ["hi", "yo"]);
        assert_ne!(controller.sent_set(&conv()).unwrap().attempt, old.attempt);
    }
}

#[test]
fn fix8_the_gate_refuses_a_question_on_a_set_the_panel_closed_on() {
    let mut settings = settings(true, false, false);
    let mut controller = ready(&mut settings);
    let frozen = controller.sent_set(&conv()).unwrap().clone();
    let details = controller.details(&conv()).unwrap().clone();
    controller.panel_closed(&conv());
    let entries: Vec<TranscriptEntry> = ["11", "12"]
        .iter()
        .map(|id| TranscriptEntry {
            from: NINA.into(),
            time: String::new(),
            text: format!("message {id}"),
            attachments: Vec::new(),
            reply: false,
        })
        .collect();
    let set = Gathered {
        attempt: frozen.attempt,
        times: vec![None; entries.len()],
        request: SummaryRequest {
            viewer_username: VIEWER.into(),
            entries,
            addressed_to_you: false,
        },
        ids: vec!["11".into(), "12".into()],
        details,
        point: None,
        begun_in_view: true,
    };
    let step = controller.dispatch_counted(
        &conv(),
        set,
        Basis::SentSet {
            frozen,
            question: PendingQuestion {
                text: "Closed?".into(),
                earlier: Vec::new(),
                search: false,
            },
        },
        false,
    );
    assert!(
        !matches!(step, Step::Ask { .. } | Step::Dispatch { .. }),
        "{step:?}"
    );
}

#[test]
fn fix8_under_a_saved_dont_ask_the_ask_click_consents_with_the_count_shown() {
    let mut settings = settings(true, false, true);
    let mut controller = ready(&mut settings);
    controller.panel_closed(&conv());
    let step = controller.ask_question(&settings, &conv(), "Saved choice?");
    let Step::LoadSpan { attempt } = step else {
        panic!("the Ask click reads, got {step:?}")
    };
    let step = controller.span_loaded(&settings, &conv(), attempt, Ok(span(two())));
    let Step::Dispatch { attempt, .. } = step else {
        panic!("a saved choice goes without a second click, got {step:?}")
    };
    let details = controller.details(&conv()).expect("the count is shown");
    assert_eq!(details.count, 2);
    let step = controller.finished(&settings, &conv(), attempt, Ok(summary("- Fictional.")));
    let Step::Ask { request, .. } = step else {
        panic!("the question goes after the summary, got {step:?}")
    };
    assert_eq!(request.question, "Saved choice?");
}

#[test]
fn fix8_whole_conversation_still_asks_with_its_count_under_a_saved_choice() {
    let mut settings = settings(true, false, true);
    let mut controller = CatchUpController::new("Claude Code");
    summarized(
        &mut controller,
        &mut settings,
        Window::WholeConversation,
        two(),
        "- Fictional.",
    );
    controller.panel_closed(&conv());
    let Step::LoadSpan { attempt } = controller.ask_question(&settings, &conv(), "Whole?") else {
        panic!("reads")
    };
    let step = controller.span_loaded(&settings, &conv(), attempt, Ok(span(two())));
    assert!(matches!(step, Step::Nothing), "{step:?}");
    assert!(matches!(controller.panel(&conv()), Panel::Confirm(_)));
}

#[test]
fn fix8_a_question_waiting_for_consent_is_dropped_when_the_person_cancels_or_leaves() {
    let mut settings = settings(true, false, false);
    let mut controller = ready(&mut settings);
    controller.panel_closed(&conv());
    let Step::LoadSpan { attempt } = controller.ask_question(&settings, &conv(), "Dropped?") else {
        panic!("reads")
    };
    controller.span_loaded(&settings, &conv(), attempt, Ok(span(two())));
    controller.cancel(&conv());
    // Choosing and finishing a summary afterwards asks nothing by itself.
    let attempt = dispatch_window(&mut controller, &mut settings, Window::SinceLastRead, two());
    let step = controller.finished(&settings, &conv(), attempt, Ok(summary("- Fictional.")));
    assert!(matches!(step, Step::Nothing), "{step:?}");
    assert_eq!(asked(&controller, &settings), 0);
}

// ===========================================================================
// Fix 9: typed question text
// ===========================================================================

#[test]
fn fix9_typed_text_is_cleared_when_the_panel_closes_or_the_conversation_changes() {
    for close in 0..4 {
        let mut settings = settings(true, false, false);
        let mut controller = ready(&mut settings);
        assert!(!controller.take_typed_clear(), "nothing to clear yet");
        match close {
            0 => controller.panel_closed(&conv()),
            1 => controller.note_presence(Some(conv()), false),
            2 => controller.note_presence(Some(other_conv()), true),
            _ => controller.left(&conv()),
        }
        assert!(controller.take_typed_clear(), "close {close}");
        assert!(!controller.take_typed_clear(), "close {close}: only once");
    }
}

// ===========================================================================
// Fix 10: "Q:" rows
// ===========================================================================

fn row_texts(view: &crate::catch_up::render::SummaryView) -> Vec<String> {
    view.rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|fragment| match fragment {
                    MessageFragment::Text(text) => text.clone(),
                    other => panic!("non-text fragment {other:?}"),
                })
                .collect::<String>()
        })
        .collect()
}

#[test]
fn fix10_q_rows_are_ordinary_rows_unless_suggestions_were_requested() {
    let text = "TL;DR: Fine.\n- Nina said hi.\nQ: Who owns the plan?";
    let plain = render_summary_with(&summary(text), false);
    assert_eq!(
        row_texts(&plain),
        ["Nina said hi.", "Q: Who owns the plan?"]
    );
    let requested = render_summary_with(&summary(text), true);
    assert_eq!(row_texts(&requested), ["Nina said hi."]);
    // The default drawing is the requested one (the shape of an M8 summary).
    assert_eq!(
        row_texts(&render_summary(&summary(text))),
        ["Nina said hi."]
    );
}

#[test]
fn fix10_only_q_rows_after_the_last_bullet_are_suggestions() {
    let text =
        "TL;DR: Fine.\nQ: Is this a bullet?\n- Nina said hi.\nQ: Real one?\nQ: Another real one?";
    assert_eq!(
        suggested_questions(text),
        ["Real one?", "Another real one?"]
    );
    let requested = render_summary_with(&summary(text), true);
    assert_eq!(
        row_texts(&requested),
        ["Q: Is this a bullet?", "Nina said hi."]
    );
    // A "Q:" row with a bullet after it is never a suggestion.
    assert!(suggested_questions("- One.\nQ: Early?\n- Two.").is_empty());
}

#[test]
fn fix10_the_controller_takes_suggestions_only_when_they_were_requested() {
    let text = "TL;DR: Fine.\nQ: Is this a bullet?\n- Nina said hi.\nQ: Real one?";
    let mut on = settings(true, false, false);
    let mut controller = CatchUpController::new("Claude Code");
    summarized(&mut controller, &mut on, Window::SinceLastRead, two(), text);
    assert!(controller.suggestions_requested(&conv()));
    assert_eq!(
        controller.questions(&on, &conv()).suggestions,
        ["Real one?"]
    );

    let mut off = settings(false, false, false);
    let mut controller = CatchUpController::new("Claude Code");
    summarized(
        &mut controller,
        &mut off,
        Window::SinceLastRead,
        two(),
        text,
    );
    assert!(!controller.suggestions_requested(&conv()));
    off.set_questions(true);
    assert!(controller.questions(&off, &conv()).suggestions.is_empty());
}

// ===========================================================================
// Fix 11: Further reading links by keyboard
// ===========================================================================

#[test]
fn fix11_enter_opens_a_focused_further_reading_link() {
    assert!(is_link_activation_key("enter"));
    for key in ["a", "escape", "tab", "backspace", "left"] {
        assert!(!is_link_activation_key(key), "{key}");
    }
}

// ===========================================================================
// Fix 12: Debug prints lengths only
// ===========================================================================

#[test]
fn fix12_no_type_that_holds_text_prints_it_in_debug() {
    let mut shown: Vec<String> = Vec::new();
    shown.push(format!(
        "{:?}",
        EarlierExchange {
            question: "zqxquestion".into(),
            answer: "zqxanswer".into(),
        }
    ));
    shown.push(format!(
        "{:?}",
        SearchedFor {
            query: "zqxquery".into(),
            from_messages: false,
        }
    ));
    shown.push(format!(
        "{:?}",
        reading(
            "zqxtitle",
            "https://zqxhost.example/zqxpath",
            "zqxhost.example"
        )
    ));
    shown.push(format!(
        "{:?}",
        PendingQuestion {
            text: "zqxpending".into(),
            earlier: vec![EarlierExchange {
                question: "zqxquestion".into(),
                answer: "zqxanswer".into(),
            }],
            search: false,
        }
    ));
    let mut full = answer_with_links(vec![reading(
        "zqxtitle",
        "https://zqxhost.example/zqxpath",
        "zqxhost.example",
    )]);
    full.text = "zqxanswertext".into();
    full.queries = vec![SearchedFor {
        query: "zqxquery".into(),
        from_messages: true,
    }];
    let view = render_answer(&full);
    shown.push(format!("{view:?}"));
    shown.push(format!("{:?}", view.searched_for));
    shown.push(format!(
        "{:?}",
        render_summary(&summary("TL;DR: zqxsummary.\n- zqxbullet."))
    ));

    let mut settings = settings(true, true, false);
    let mut controller = ready(&mut settings);
    let (attempt, _) = ask(&mut controller, &settings, "zqxasked?");
    controller.question_answered(&settings, &conv(), attempt, Ok(full));
    let (_, _) = ask(&mut controller, &settings, "zqxwaiting?");
    controller.tap_suggestion(&conv(), 0);
    let questions = controller.questions(&settings, &conv());
    shown.push(format!("{questions:?}"));
    for entry in &questions.entries {
        shown.push(format!("{entry:?}"));
        shown.push(format!("{:?}", entry.outcome));
    }
    for text in &shown {
        assert!(!text.contains("zqx"), "Debug printed text: {text}");
    }
}

// ===========================================================================
// Fix 13: the switches go off with Catch me up
// ===========================================================================

#[test]
fn fix13_turning_catch_me_up_off_turns_both_question_switches_off_and_saves_them() {
    let mut settings = settings(true, true, false);
    assert!(settings.questions && settings.web_search);
    settings.set_enabled(false);
    assert!(!settings.questions && !settings.web_search);
    let mut saved = String::new();
    settings.serialize_into(&mut saved);
    assert!(!saved.contains("catch_up.questions"), "{saved}");
    assert!(!saved.contains("catch_up.web_search"), "{saved}");
    // Turning it back on does not bring them back.
    settings.set_enabled(true);
    assert!(!settings.questions && !settings.web_search);
    let mut saved = String::new();
    settings.serialize_into(&mut saved);
    assert!(!saved.contains("catch_up.questions"), "{saved}");
    // Only the questions switch on: it goes off too.
    let mut settings = self::settings(true, false, false);
    settings.set_enabled(false);
    assert!(!settings.questions);
}

// ===========================================================================
// Fix 14: the question box on the empty state
// ===========================================================================

#[test]
fn fix14_the_question_box_shows_under_a_summary_in_its_empty_state() {
    let empty = render_summary(&summary("---"));
    assert!(empty.empty_state.is_some());
    assert!(summary_shows_questions(&empty));
    let normal = render_summary(&summary("TL;DR: Fine.\n- Nina said hi."));
    assert!(summary_shows_questions(&normal));
    // The controller draws the box for a completed summary in its empty state.
    let mut settings = settings(true, false, false);
    let mut controller = CatchUpController::new("Claude Code");
    summarized(
        &mut controller,
        &mut settings,
        Window::SinceLastRead,
        two(),
        "---",
    );
    let view = controller.questions(&settings, &conv());
    assert!(view.box_shown);
    assert!(view.box_enabled);
}

// ===========================================================================
// Fix pass 2 (7 December 2026), tests written before the fixes. Each is
// prefixed `fix2b_` and names the number of the fix pass 2 plan it holds to.
// ===========================================================================

// ---- Plan 1: the sent set only in the opening the summary started in ------

#[test]
fn fix2b_1_a_summary_that_finishes_in_a_later_opening_makes_no_sent_set() {
    for close in 0..3 {
        let mut settings = settings(true, false, false);
        let mut controller = CatchUpController::new("Claude Code");
        controller.note_presence(Some(conv()), true);
        let attempt = dispatch_window(&mut controller, &mut settings, Window::SinceLastRead, two());
        // Closed while the summary is being written, then opened again.
        match close {
            0 => {
                controller.note_presence(Some(conv()), false);
                controller.note_presence(Some(conv()), true);
            }
            1 => {
                controller.panel_closed(&conv());
                controller.note_presence(Some(conv()), true);
            }
            _ => {
                controller.note_presence(Some(other_conv()), true);
                controller.note_presence(Some(conv()), true);
            }
        }
        let step = controller.finished(
            &settings,
            &conv(),
            attempt,
            Ok(summary("TL;DR: Fictional.\n- Nina said hi.")),
        );
        assert!(matches!(step, Step::Nothing), "close {close}: {step:?}");
        // The summary itself still shows.
        let Panel::Ready(shown) = controller.panel(&conv()) else {
            panic!("close {close}: the summary shows")
        };
        assert!(shown.text.contains("Nina said hi"));
        assert!(
            controller.sent_set(&conv()).is_none(),
            "close {close}: no sent set for a summary from an earlier opening"
        );
        // A question goes through the confirm step, with its count.
        let step = controller.ask_question(&settings, &conv(), "After the reopening?");
        let Step::LoadSpan { attempt } = step else {
            panic!("close {close}: a question reads and asks again, got {step:?}")
        };
        let step = controller.span_loaded(&settings, &conv(), attempt, Ok(span(two())));
        assert!(matches!(step, Step::Nothing), "close {close}: {step:?}");
        let Panel::Confirm(disclosure) = controller.panel(&conv()) else {
            panic!("close {close}: the confirm step comes with its count")
        };
        assert_eq!(disclosure.count, 2);
    }
}

#[test]
fn fix2b_1_a_summary_that_finishes_in_the_opening_it_started_in_keeps_its_sent_set() {
    let mut settings = settings(true, false, false);
    let mut controller = CatchUpController::new("Claude Code");
    controller.note_presence(Some(conv()), true);
    let attempt = dispatch_window(&mut controller, &mut settings, Window::SinceLastRead, two());
    // The same opening, noted again and again.
    controller.note_presence(Some(conv()), true);
    controller.note_presence(Some(conv()), true);
    controller.finished(&settings, &conv(), attempt, Ok(summary("- Fictional.")));
    assert!(controller.sent_set(&conv()).is_some());
    let step = controller.ask_question(&settings, &conv(), "Same opening?");
    assert!(matches!(step, Step::Ask { .. }), "{step:?}");
}

// ---- Plan 2: a search-on run with no opening event is refused -------------

#[test]
fn fix2b_2_a_search_on_run_with_no_opening_event_is_refused() {
    let lines = vec![
        search("toolu_1", "fictional topic"),
        result_event("toolu_1", "[]", Some(structured(&[vec![GOOD_A]]))),
        final_result("Answer.", &[1]),
    ];
    assert_eq!(
        ask_fake(lines, true).err(),
        Some(QuestionError::ForbiddenTool)
    );
    // Even a run with no search at all.
    let lines = vec![
        assistant(json!([{"type": "text", "text": "Fictional."}])),
        final_result("Answer.", &[]),
    ];
    assert_eq!(
        ask_fake(lines, true).err(),
        Some(QuestionError::ForbiddenTool)
    );
    // The same stream with its opening event is an answer.
    let lines = vec![
        init_search(),
        search("toolu_1", "fictional topic"),
        result_event("toolu_1", "[]", Some(structured(&[vec![GOOD_A]]))),
        final_result("Answer.", &[1]),
    ];
    assert!(ask_fake(lines, true).is_ok());
}

// ---- Plan 3: hosts in plain ASCII form only -------------------------------

fn shown_domains(address: &str) -> Vec<String> {
    let lines = stream(
        vec![
            search("toolu_1", "fictional topic"),
            result_event(
                "toolu_1",
                "[]",
                Some(structured(&[vec![("Under test", address), GOOD_A]])),
            ),
        ],
        "Answer.",
        &[],
    );
    answered(ask_fake(lines, true))
        .reading
        .iter()
        .map(|link| link.domain.clone())
        .collect()
}

#[test]
fn fix2b_3_a_host_that_is_not_plain_ascii_letters_digits_hyphens_and_dots_is_dropped() {
    let bad = [
        // Look-alike and non-ASCII letters.
        "https://caf\u{e9}.fictional.example/",
        "https://\u{430}pple.fictional.example/",
        "https://fictional.\u{435}xample/",
        "https://\u{3b1}lpha.fictional.example/",
        // Full-width and compatibility forms.
        "https://\u{ff47}ood.fictional.example/",
        "https://good.fictional.\u{ff45}xample/",
        "https://\u{fb01}ctional.example/",
        "https://good\u{2024}fictional.example/",
        // Numeric and hex hosts.
        "https://127.0.0.1/",
        "https://127.0.0.1:8080/p",
        "https://0x7f.1/",
        "https://0x7f.0x0.0x0.0x1/",
        "https://0x7f000001/",
        "https://2130706433/",
        "https://1.2.3/",
        "https://example.fictional.123/",
        "https://[::1]/",
        // Empty labels.
        "https://a..fictional.example/",
        "https://fictional.example./",
        "https://.fictional.example/",
        "https://./",
        // Other characters.
        "https://my_host.fictional.example/",
        "https://a+b.fictional.example/",
        "https://a%41.fictional.example/",
        "https://a*.fictional.example/",
    ];
    for address in bad {
        assert_eq!(
            shown_domains(address),
            ["news.fictional.example"],
            "{address:?} must be dropped"
        );
    }
    // Plain hosts still show, in lower case.
    assert_eq!(
        shown_domains("https://Good-Host.Fictional.Example:8443/p"),
        ["good-host.fictional.example", "news.fictional.example"]
    );
    assert_eq!(
        shown_domains("http://a1.b2.fictional.example/"),
        ["a1.b2.fictional.example", "news.fictional.example"]
    );
    assert_eq!(
        shown_domains("https://localhost/"),
        ["localhost", "news.fictional.example"]
    );
    // A last label with a digit and a letter is a name, not a number.
    assert_eq!(
        shown_domains("https://fictional.example.x1/"),
        ["fictional.example.x1", "news.fictional.example"]
    );
}

#[test]
fn fix2b_3_a_bad_host_is_dropped_again_at_draw_and_at_click() {
    let answer = answer_with_links(vec![
        reading("Numeric", "https://127.0.0.1/p", "good.fictional.example"),
        reading("Hex", "https://0x7f.1/p", "good.fictional.example"),
        reading(
            "Look-alike",
            "https://\u{430}pple.fictional.example/p",
            "good.fictional.example",
        ),
        reading(
            "Full-width",
            "https://\u{ff47}ood.fictional.example/p",
            "good.fictional.example",
        ),
        reading("Empty label", "https://a..fictional.example/p", "a"),
        reading("Fine", "https://real.fictional.example/p", "x"),
    ]);
    let view = render_answer(&answer);
    assert_eq!(view.further_reading.len(), 1);
    assert_eq!(view.further_reading[0].domain, "real.fictional.example");
    let mut hand = view.clone();
    hand.further_reading = vec![
        reading("Numeric", "https://127.0.0.1/p", "a"),
        reading("Hex", "https://0x7f.1/p", "a"),
        reading("Look-alike", "https://\u{430}pple.fictional.example/p", "a"),
        reading(
            "Fine",
            "https://ok.fictional.example/p",
            "ok.fictional.example",
        ),
    ];
    let mut opener = Opener(Vec::new());
    for index in 0..3 {
        assert!(!open_further_reading(&hand, index, &mut opener), "{index}");
    }
    assert!(opener.0.is_empty());
    assert!(open_further_reading(&hand, 3, &mut opener));
}

// ---- Plan 4: "@" is refused only before the host --------------------------

#[test]
fn fix2b_4_an_at_sign_in_the_path_query_or_fragment_is_allowed() {
    for (address, domain) in [
        ("https://medium.com/@someone/post", "medium.com"),
        ("https://www.youtube.com/@channel", "www.youtube.com"),
        (
            "https://www.youtube.com:443/@channel/videos",
            "www.youtube.com",
        ),
        (
            "https://fictional.example/p?by=@someone",
            "fictional.example",
        ),
        ("https://fictional.example/p#@someone", "fictional.example"),
        ("https://fictional.example?by=@someone", "fictional.example"),
        ("http://fictional.example#@x", "fictional.example"),
    ] {
        assert_eq!(
            shown_domains(address),
            [domain, "news.fictional.example"],
            "{address:?} must show"
        );
    }
}

#[test]
fn fix2b_4_an_at_sign_before_the_host_is_still_refused() {
    for address in [
        "https://evil.example@good.fictional.example/",
        "https://a:b@good.fictional.example/",
        "https://@good.fictional.example/",
        "https://a@good.fictional.example",
        "https://good.fictional.example@/",
        "https://a@b@good.fictional.example/p",
        "https://good.fictional.example@evil.example/@someone",
        // The other rules stay.
        "https://medium.com/\\@someone",
        "https://medium.com/@some one",
        "https://medium.com/@some\tone",
        "https://medium.com/@some\u{200b}one",
        "https://medium.com/@some\u{7}one",
    ] {
        assert_eq!(
            shown_domains(address),
            ["news.fictional.example"],
            "{address:?} must be dropped"
        );
    }
    // At click time too.
    let view = render_answer(&answer_with_links(vec![reading(
        "Fine",
        "https://medium.com/@someone/post",
        "medium.com",
    )]));
    assert_eq!(view.further_reading.len(), 1);
    let mut hand = view.clone();
    hand.further_reading = vec![
        reading("At", "https://a:b@good.fictional.example/", "a"),
        reading("Path", "https://medium.com/@someone/post", "medium.com"),
    ];
    let mut opener = Opener(Vec::new());
    assert!(!open_further_reading(&hand, 0, &mut opener));
    assert!(open_further_reading(&hand, 1, &mut opener));
    assert_eq!(opener.0, ["https://medium.com/@someone/post"]);
}

// ---- Plan 5: redacted_thinking is allowed ---------------------------------

#[test]
fn fix2b_5_a_redacted_thinking_block_is_allowed_like_thinking() {
    let blocks = json!([
        {"type": "redacted_thinking", "data": "fictional-opaque"},
        {"type": "thinking", "thinking": "", "signature": "fictional"},
        {"type": "text", "text": "Let me check that."},
        {"type": "tool_use", "id": "toolu_1", "name": "WebSearch",
         "input": {"query": "fictional topic", "mode": "standard"}},
    ]);
    let lines = stream(
        vec![
            assistant(blocks),
            result_event("toolu_1", "[]", Some(structured(&[vec![GOOD_A]]))),
        ],
        "Answer.",
        &[1],
    );
    let answer = answered(ask_fake(lines, true));
    assert_eq!(urls(&answer), [GOOD_A.1]);
    // Still refused beside it: any other kind.
    let blocks = json!([
        {"type": "redacted_thinking", "data": "fictional-opaque"},
        {"type": "server_tool_use", "id": "srv_1", "name": "WebSearch", "input": {}},
    ]);
    let lines = stream(vec![assistant(blocks)], "Answer.", &[]);
    assert_eq!(
        ask_fake(lines, true).err(),
        Some(QuestionError::ForbiddenTool)
    );
}

// ---- Plan 6: the search mode ignores case ---------------------------------

#[test]
fn fix2b_6_standard_in_any_case_passes_and_extended_in_any_case_is_refused() {
    let run = |mode: &str| {
        let lines = stream(
            vec![
                assistant(search_blocks("toolu_1", "fictional topic", Some(mode))),
                result_event("toolu_1", "[]", Some(structured(&[vec![GOOD_A]]))),
            ],
            "Answer.",
            &[1],
        );
        ask_fake(lines, true)
    };
    for mode in ["standard", "Standard", "STANDARD", "StAnDaRd"] {
        assert!(run(mode).is_ok(), "{mode:?} must pass");
    }
    for mode in ["extended", "Extended", "EXTENDED", "eXtEnDeD"] {
        assert_eq!(
            run(mode).err(),
            Some(QuestionError::ExtendedSearch),
            "{mode:?} must be refused"
        );
    }
    // Anything else is still refused, and so is a padded name.
    for mode in ["basic", "deep", "", " standard", "standard ", "standards"] {
        assert!(run(mode).is_err(), "{mode:?} must refuse");
    }
}

// ---- Plan 7: Space opens a focused link -----------------------------------

#[test]
fn fix2b_7_space_as_well_as_enter_opens_a_focused_further_reading_link() {
    assert!(is_link_activation_key("enter"));
    assert!(is_link_activation_key("space"));
    for key in ["a", "escape", "tab", "backspace", "left", "Space", " ", ""] {
        assert!(!is_link_activation_key(key), "{key:?}");
    }
}

// ---- Plan 8: no Whole conversation while questions are off ----------------

#[test]
fn fix2b_8_the_controller_refuses_whole_conversation_while_questions_are_off() {
    let settings_off = settings(false, false, false);
    let mut controller = CatchUpController::new("Claude Code");
    let step = controller.choose_window(&settings_off, &conv(), Window::WholeConversation, NOW_MS);
    assert!(matches!(step, Step::Nothing), "{step:?}");
    assert!(matches!(controller.panel(&conv()), Panel::Hidden));
    assert!(controller.last_window(&conv()).is_none());
    // The other windows still start.
    let step = controller.choose_window(&settings_off, &conv(), Window::LastHour, NOW_MS);
    assert!(matches!(step, Step::LoadSpan { .. }), "{step:?}");

    // Chosen with questions on, then questions turned off: choosing it again
    // is refused, whatever the menu shows.
    let mut settings_on = settings(true, false, false);
    let mut controller = CatchUpController::new("Claude Code");
    summarized(
        &mut controller,
        &mut settings_on,
        Window::WholeConversation,
        two(),
        "- Fictional.",
    );
    settings_on.set_questions(false);
    controller.settings_changed(&settings_on);
    let step = controller.choose_window(&settings_on, &conv(), Window::WholeConversation, NOW_MS);
    assert!(matches!(step, Step::Nothing), "{step:?}");
    // With questions back on it starts again.
    settings_on.set_questions(true);
    let step = controller.choose_window(&settings_on, &conv(), Window::WholeConversation, NOW_MS);
    assert!(matches!(step, Step::LoadSpan { .. }), "{step:?}");
}

// ===========================================================================
// Fix pass 3 (8 December 2026): the demo stopped at the confirm step. These
// drive the controller as a real build does (presence fails closed).
// ===========================================================================

/// Reads the span for a click the controller already started.
fn load_two(controller: &mut CatchUpController, settings: &CatchUpSettings, step: Step) -> Step {
    let Step::LoadSpan { attempt } = step else {
        panic!("a click reads the messages, got {step:?}")
    };
    controller.note_point(&conv(), attempt, Some(MessageId::new("10")));
    controller.note_span_facts(
        &conv(),
        attempt,
        SpanFacts {
            newest_message: Some(12),
            ..SpanFacts::default()
        },
    );
    controller.span_loaded(settings, &conv(), attempt, Ok(span(two())))
}

/// A person who ticked "Don't ask again" and clicks Catch me up, with the
/// window saying the panel is showing their conversation, goes straight to
/// the summary: no confirm step, in a real build.
#[test]
fn fix3c_a_saved_dont_ask_click_with_the_panel_showing_sends_without_asking() {
    let settings = settings(false, false, true);
    let mut controller = CatchUpController::new("Claude Code");
    controller.fail_closed_for_test();
    controller.note_presence(Some(conv()), true);
    let step = controller.click(&settings, &conv());
    let step = load_two(&mut controller, &settings, step);
    assert!(
        matches!(step, Step::Dispatch { .. }),
        "sent without a confirm step, got {step:?}"
    );
}

/// A click the window never reported presence for is not a consent to skip
/// the count: the confirm step shows (fails closed). Send on it then works
/// once the window reports the panel showing; it never does nothing.
#[test]
fn fix3c_send_on_a_confirm_shown_without_presence_sends_once_presence_is_noted() {
    let mut settings = settings(false, false, true);
    let mut controller = CatchUpController::new("Claude Code");
    controller.fail_closed_for_test();
    // The click is made before the window reports anything (as the demo
    // did); the report comes when the messages arrive.
    let step = controller.click(&settings, &conv());
    controller.note_presence(Some(conv()), true);
    let step = load_two(&mut controller, &settings, step);
    assert!(matches!(step, Step::Nothing), "{step:?}");
    assert!(
        matches!(controller.panel(&conv()), Panel::Confirm(_)),
        "a click with no reported presence asks first"
    );
    controller.advance_clock_for_test(std::time::Duration::from_secs(1));
    let step = controller.send(&mut settings, &conv(), false);
    assert!(
        matches!(step, Step::Dispatch { .. }),
        "Send sends, got {step:?}"
    );
}

/// The demo's scene code must report the panel showing before it clicks,
/// as the person's own click does (the window has no test harness, so this
/// checks the source order in the one function that sets a scene up).
#[test]
fn fix3c_the_demo_scene_reports_the_panel_showing_before_it_clicks() {
    // A Windows checkout may carry CRLF line endings.
    let source = include_str!("../views/app_window/catch_up.rs").replace("\r\n", "\n");
    let start = source
        .find("pub(super) fn show_demo_catch_up(")
        .expect("the scene function");
    let body = &source[start..];
    let end = body.find("\n    }\n").expect("the end of the function");
    let body = &body[..end];
    let shown = body
        .find("set_right_pane(RightPaneMode::CatchUp)")
        .expect("the scene shows the panel");
    let noted = body[shown..]
        .find("self.catch_up_note_presence();")
        .map(|at| at + shown)
        .expect("the scene reports the panel showing");
    let clicked = body.find(".click(&settings").expect("the scene clicks");
    assert!(
        shown < noted && noted < clicked,
        "presence is reported after the panel shows and before the click"
    );
}
