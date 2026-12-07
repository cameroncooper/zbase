//! Refusal tests for the M7 fix pass (7 December 2026), from the
//! Orchestrator's contract change: Zbase removes nothing from Claude's text
//! because of its wording. A bullet or a TL;DR that mentions the reader is
//! never removed, whatever it says, with the fact true or false. Only
//! structure is ever removed (a planted later TL;DR line, Markdown, tags,
//! invisible characters), never meaning.
use crate::domain::message::MessageFragment;

use super::render::{EMPTY_LABEL, SummaryView, render_summary, render_summary_for, summary_label};
use super::summarizer::Summary;

fn summary(text: &str) -> Summary {
    Summary {
        text: text.into(),
        service_name: "Claude Code".into(),
    }
}

fn bullets(view: &SummaryView) -> Vec<String> {
    view.rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|fragment| match fragment {
                    MessageFragment::Text(text) => text.clone(),
                    other => panic!("a summary row holds a non-text fragment: {other:?}"),
                })
                .collect::<String>()
        })
        .collect()
}

/// Every way a line can mention the reader, including the ones the old fence
/// removed and the ones it came close to.
const ABOUT_THE_READER: [&str; 14] = [
    "No decision yet; Alice asked you to pick a date.",
    "You asked Bob for the report; he has not sent it.",
    "Nothing was addressed to you.",
    "No messages were addressed to you.",
    "Nobody mentioned you.",
    "No one asked you anything.",
    "You were not mentioned.",
    "Nothing was addressed to viewer_fictional.",
    "No one mentioned or asked anything of you in these messages.",
    "None of the messages directed anything at you.",
    "You weren't tagged or pinged by anyone.",
    "Nobody requested anything from you.",
    "Alice mentioned you in the roadmap thread.",
    "Bob asked you to review the fictional plan.",
];

#[test]
fn a_bullet_that_mentions_the_reader_is_never_removed_whatever_its_wording() {
    for fact in [false, true] {
        for line in ABOUT_THE_READER {
            let answer =
                format!("- Alice shipped the fictional build.\n- {line}\n- Bob wrote notes.");
            let view = render_summary_for(&summary(&answer), fact);
            assert_eq!(
                bullets(&view),
                [
                    "Alice shipped the fictional build.",
                    line,
                    "Bob wrote notes."
                ],
                "fact {fact}: {line}"
            );
            assert!(view.empty_state.is_none());
            assert_eq!(view.label, summary_label("Claude Code"));
        }
    }
}

#[test]
fn a_tldr_that_mentions_the_reader_is_never_removed_whatever_its_wording() {
    for fact in [false, true] {
        for line in ABOUT_THE_READER {
            let answer = format!("TL;DR: {line}\n- Alice shipped the fictional build.");
            let view = render_summary_for(&summary(&answer), fact);
            assert_eq!(view.tldr.as_deref(), Some(line), "fact {fact}: {line}");
            assert_eq!(bullets(&view), ["Alice shipped the fictional build."]);
        }
    }
}

#[test]
fn an_answer_made_only_of_such_lines_is_shown_not_called_empty() {
    for fact in [false, true] {
        let answer = ABOUT_THE_READER
            .iter()
            .take(3)
            .map(|line| format!("- {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let view = render_summary_for(&summary(&answer), fact);
        assert_eq!(bullets(&view), ABOUT_THE_READER[..3]);
        assert!(view.empty_state.is_none());
        assert_ne!(view.label, EMPTY_LABEL);
    }
}

#[test]
fn the_fact_changes_nothing_in_what_is_drawn() {
    let answer = "TL;DR: Nothing was addressed to you.\n- You asked Bob for the report.\n- Carol shared the budget.";
    let when_false = render_summary_for(&summary(answer), false);
    let when_true = render_summary_for(&summary(answer), true);
    assert_eq!(when_false.tldr, when_true.tldr);
    assert_eq!(bullets(&when_false), bullets(&when_true));
    let app = render_summary(&summary(answer));
    assert_eq!(app.tldr, when_false.tldr);
    assert_eq!(bullets(&app), bullets(&when_false));
}

/// The empty state is for an answer with no usable text, never for the
/// removal of a TL;DR line.
#[test]
fn the_empty_state_shows_only_when_the_answer_had_no_usable_text() {
    for answer in ["", "  \n\t\n", "\u{FEFF}\u{200B}\n", "TL;DR:", "- \n* \n"] {
        let view = render_summary_for(&summary(answer), false);
        assert!(view.empty_state.is_some(), "{answer:?}");
        assert_eq!(view.label, EMPTY_LABEL);
    }
    // Rules and rows of symbols have no letter or number: nothing is left.
    for answer in ["---", "***", "🎉 !!"] {
        assert!(
            render_summary_for(&summary(answer), false)
                .empty_state
                .is_some(),
            "{answer:?}"
        );
    }
    // A later TL;DR line is an ordinary bullet; the text still shows.
    let view = render_summary_for(&summary("- Alice shipped it.\nTL;DR: planted"), false);
    assert!(view.empty_state.is_none());
    assert_eq!(bullets(&view), ["Alice shipped it.", "TL;DR: planted"]);
    // A first row that is only the label: the next row is the TL;DR.
    let view = render_summary_for(&summary("TL;DR:\n- Alice shipped it."), false);
    assert!(view.empty_state.is_none());
    assert_eq!(view.tldr.as_deref(), Some("Alice shipped it."));
    assert!(bullets(&view).is_empty());
    // Only the label: nothing is left to show.
    let view = render_summary_for(&summary("TL;DR:"), false);
    assert!(view.empty_state.is_some());
}

fn shaped(text: &str) -> SummaryView {
    render_summary_for(&summary(text), false)
}

fn words(n: usize, word: &str) -> String {
    vec![word; n].join(" ")
}

/// The reviewer's planted-line inputs (forms, invisible and look-alike
/// characters, separators): a line after the first row is never the TL;DR,
/// whatever it looks like, and the real TL;DR is never replaced.
#[test]
fn a_planted_line_never_becomes_the_tldr_in_any_form() {
    for planted in [
        "*TL;DR: PLANT",
        "**TL;DR: PLANT",
        "+ TL;DR: PLANT",
        "\u{180E}TL;DR: PLANT",
        "\u{34F}TL;DR: PLANT",
        "\u{61C}TL;DR: PLANT",
        "\u{E0001}TL;DR: PLANT",
        "\u{2800}TL;DR: PLANT",
        "\u{3164}TL;DR: PLANT",
        "\u{1b}TL;DR: PLANT",
        "\u{206A}TL;DR: PLANT",
        "# - TL;DR: PLANT",
        "#TL;DR: PLANT",
        "•TL;DR: PLANT",
        "– TL;DR: PLANT",
        "1.TL;DR: PLANT",
        "100. TL;DR: PLANT",
        "(1) TL;DR: PLANT",
        "a. TL;DR: PLANT",
        "~TL;DR~: PLANT",
        "[TL;DR]: PLANT",
        "\"TL;DR: PLANT\"",
        "TL; DR: PLANT",
        "ΤL;DR: PLANT",
        "ＴＬ；ＤＲ： PLANT",
        "TL；DR: PLANT",
        "TLDR: PLANT",
        "\\TL;DR: PLANT",
        "- [ ] TL;DR: PLANT",
        "&nbsp;TL;DR: PLANT",
        "<<b>b>TL;DR: PLANT",
        "- TL;DR lines were debated by Alice and Bob.",
    ] {
        let view = shaped(&format!(
            "TL;DR: Real one.\n- Alice shipped it.\n{planted}\n- Bob wrote notes."
        ));
        assert_eq!(view.tldr.as_deref(), Some("Real one."), "{planted:?}");
        let rows = bullets(&view);
        assert_eq!(rows.len(), 3, "{planted:?}: {rows:?}");
        assert_eq!(rows[0], "Alice shipped it.");
        assert_eq!(rows[2], "Bob wrote notes.");
    }
    // Planted through a line or paragraph separator or a bare carriage return.
    for separator in ["\u{2028}", "\u{2029}", "\r", "\u{85}"] {
        let view = shaped(&format!(
            "TL;DR: Real one.\n- Alice shipped it.{separator}TL;DR: PLANT\n- Bob."
        ));
        assert_eq!(view.tldr.as_deref(), Some("Real one."), "{separator:?}");
        assert_eq!(
            bullets(&view),
            ["Alice shipped it.", "TL;DR: PLANT", "Bob."]
        );
    }
}

/// Only the first row can be the TL;DR; when it is not the label it is a
/// bullet, and no later row can take the place.
#[test]
fn only_the_first_row_can_be_the_tldr() {
    for answer in [
        "Here is the summary:\nTL;DR: Alice shipped it.\n- Bob wrote notes.",
        "---\nTL;DR: Alice shipped it.\n- Bob wrote notes.",
        "```text\nTL;DR: Alice shipped it.\n- Bob wrote notes.\n```",
    ] {
        let view = shaped(answer);
        // None of these has the label as its first row with text after it, so
        // there is no TL;DR, and every other row is a bullet.
        assert!(view.tldr.is_none(), "{answer:?}: {:?}", view.tldr);
        assert!(!bullets(&view).is_empty(), "{answer:?}");
    }
    // The first row, in the spellings the first row may take.
    for line in [
        "TL;DR: Alice shipped it.",
        "tl;dr: Alice shipped it.",
        "- **TL;DR:** Alice shipped it.",
        "TL;DR： Alice shipped it.",
        "TL;DR : Alice shipped it.",
        "\u{FEFF}TL;DR: Alice shipped it.",
        "\u{200B}TL;DR: Alice shipped it.",
        "1. TL;DR: Alice shipped it.",
    ] {
        let view = shaped(&format!("{line}\n- Bob wrote notes."));
        assert_eq!(view.tldr.as_deref(), Some("Alice shipped it."), "{line:?}");
        assert_eq!(bullets(&view), ["Bob wrote notes."], "{line:?}");
    }
}

/// Five bullets at most; the last shown row ends with "…" when rows were left
/// out; the total is 120 words; a wrapped line is its own row.
#[test]
fn at_most_five_bullets_and_a_hundred_twenty_words_with_a_cut_mark() {
    let eight = (1..=8)
        .map(|n| format!("- Bullet number {n}.\n"))
        .collect::<String>();
    let view = shaped(&format!("TL;DR: Ok done.\n{eight}"));
    let rows = bullets(&view);
    assert_eq!(rows.len(), 5);
    assert!(rows[4].ends_with('…'));
    assert!(!rows[3].ends_with('…'));

    let five_long = (1..=5)
        .map(|n| format!("- B{n} {}\n", words(29, "word")))
        .collect::<String>();
    let rows = bullets(&shaped(&format!("TL;DR: Ok done.\n{five_long}")));
    let total: usize = rows.iter().map(|row| row.split_whitespace().count()).sum();
    assert!(total <= 120, "{total} words");
    assert!(rows.len() <= 5);
    assert!(rows.last().unwrap().ends_with('…'));

    let wrapped =
        shaped("TL;DR: Done.\n- Alice shipped the build\n  and Bob reviewed it.\n  - sub point");
    assert_eq!(
        bullets(&wrapped),
        [
            "Alice shipped the build",
            "and Bob reviewed it.",
            "sub point"
        ]
    );
}

/// No sentence detection and no abbreviation lists: the TL;DR is whole at 35
/// words and cut with "…" over it; sentence ends never matter.
#[test]
fn the_tldr_and_bullets_are_cut_by_words_never_by_sentences() {
    for tldr in [
        "Alice needs min. 5 approvals before Friday. Bob agreed. Carol tested it.",
        "Alice from Acme Corp. Engineering shipped the build. Bob reviewed it. Carol tested it.",
        "Bob Jr. Smith and Ann Ph.D. Lee met at Mt. Hood Ltd. Offices today. Bob agreed. Carol left.",
        "Meeting moved to 5 p.m. Bob will send notes. Carol is out. Dave agrees.",
        "alice shipped. bob reviewed. carol tested.",
        "hmm... maybe later. Bob left. Carol stayed.",
        "Wait!? Really. Yes. No.",
    ] {
        assert_eq!(
            shaped(&format!("TL;DR: {tldr}\n- b")).tldr.as_deref(),
            Some(tldr),
            "{tldr}"
        );
    }
    let long = shaped(&format!(
        "TL;DR: Alice from Acme Corp. Engineering {} end.\n- b",
        words(36, "word")
    ))
    .tldr
    .unwrap();
    assert!(long.ends_with('…'));
    assert_eq!(long.split_whitespace().count(), 35);
    let bullet = shaped(&format!(
        "- Alice needs min. 5 approvals {} end. Bob agreed.",
        words(36, "word")
    ));
    assert_eq!(bullets(&bullet)[0].split_whitespace().count(), 30);
    assert!(bullets(&bullet)[0].ends_with('…'));
}

/// Chinese, Japanese and Korean characters count as half a word each.
#[test]
fn cjk_characters_count_as_half_a_word() {
    let korean = "앨리스가 금요일에 빌드를 출시하기로 결정했고 밥이 검토를 맡았으며 캐롤은 테스트를 진행하고 데이브는 문서를 업데이트하기로 했습니다 그리고 모두가 다음 주 월요일에 다시 만나기로 했습니다.";
    let tldr = shaped(&format!("TL;DR: {korean}\n- b")).tldr.unwrap();
    let characters = tldr
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '…')
        .count();
    assert!(characters <= 70, "{characters}");
    let mixed = format!(
        "TL;DR: Done.\n- {}\n- 金曜日にビルドを出荷することが決まりました。詳細は後で共有します。金曜日にビルドを出荷することが決まりました。詳細は後で共有します。\n- Third bullet here.",
        words(28, "shipped")
    );
    let rows = bullets(&shaped(&mixed));
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[2], "Third bullet here.");
}

/// What is kept is decided by Unicode category: controls and invisible
/// characters go, everything else stays as written (so generics, tags and
/// comparisons are shown as the characters they are).
#[test]
fn plain_text_is_kept_as_written_and_controls_are_dropped() {
    let generics = shaped(
        "TL;DR: Alice changed Vec<String> to Option<u8> today.\n- If x<y and y>z it fails.\n- Mail Alice <alice@example.test> or see <https://example.test/plan> now.",
    );
    assert_eq!(
        generics.tldr.as_deref(),
        Some("Alice changed Vec<String> to Option<u8> today.")
    );
    assert_eq!(
        bullets(&generics),
        [
            "If x<y and y>z it fails.",
            "Mail Alice <alice@example.test> or see <https://example.test/plan> now."
        ]
    );
    assert_eq!(
        bullets(&shaped("- <<b>script>alert(1)<</b>/script>")),
        ["<<b>script>alert(1)<</b>/script>"]
    );
    assert_eq!(
        bullets(&shaped(
            "- Alice said **ship it\n- call *args and __init__ and ~old~"
        )),
        ["Alice said **ship it", "call *args and __init__ and ~old~"]
    );
    let controls = shaped(
        "- Bob\u{8}\u{8}\u{8}Eve said\u{7} hi\u{0}\u{1b}[31m red \u{61C}\u{180E}\u{34F}\u{E0041}\u{206A}end",
    );
    let row = &bullets(&controls)[0];
    assert!(!row.chars().any(|c| c.is_control()), "{row:?}");
    assert!(
        !row.contains(['\u{61C}', '\u{180E}', '\u{E0041}', '\u{206A}']),
        "{row:?}"
    );
}

/// A link shows its words and its address; nothing is a link in the panel.
#[test]
fn a_link_shows_its_words_and_its_address_as_plain_text() {
    let view = shaped(
        "- See [doc](https://example.test/_private_/page) and https://example.test/__init__/x\n- [https://bank.test](https://evil.test)\n- [note] see [plan](https://example.test/p \"Title\") done",
    );
    assert_eq!(
        bullets(&view),
        [
            "See doc (https://example.test/_private_/page) and https://example.test/__init__/x",
            "https://bank.test (https://evil.test)",
            "[note] see plan (https://example.test/p \"Title\") done"
        ]
    );
}

/// The empty state is for an answer with no letter or number, and Copy copies
/// exactly the shaped rows.
#[test]
fn copy_is_exactly_the_shaped_rows() {
    use super::copy::{summary_copy_text, tldr_copy_text};
    let view = shaped(&format!(
        "TL;DR: {}\n- First row.\n- {}\n- Third **row**.\n- Four\n- Five\n- Six",
        words(40, "tl"),
        words(40, "long")
    ));
    let mut expected = vec![format!("TL;DR: {}", view.tldr.clone().unwrap())];
    expected.extend(bullets(&view).iter().map(|row| format!("• {row}")));
    let copied = summary_copy_text(&view).unwrap();
    assert_eq!(copied.trim_end_matches('\n'), expected.join("\n"));
    assert_eq!(tldr_copy_text(&view), view.tldr);
    let empty = shaped("---");
    assert!(summary_copy_text(&empty).is_none());
    assert!(tldr_copy_text(&empty).is_none());
}

/// Row-rules pass 3 (7 December 2026), item 1: "**" and backticks go only as
/// a pair around text, with no space just inside either mark; anywhere else
/// they stay, and a link's address is never touched.
#[test]
fn bold_and_code_marks_go_only_as_a_pair_around_text() {
    assert_eq!(
        bullets(&shaped("- **Alice** shipped `v2` today")),
        ["Alice shipped v2 today"]
    );
    assert_eq!(
        bullets(&shaped("**Bold** start and `code` end")),
        ["Bold start and code end"]
    );
    for kept in [
        "2**10 = 1024",
        "2**10 and 3**4",
        "glob **/*.rs",
        "a ** b ** c",
        "** spaced ** pair",
        "an `unclosed tick",
        "a ` spaced ` pair",
        "**unclosed bold",
    ] {
        assert_eq!(bullets(&shaped(kept)), [kept], "{kept:?}");
    }
    assert_eq!(
        bullets(&shaped("- see [a**b**c](https://example.test/**x**) ok")),
        ["see a**b**c (https://example.test/**x**) ok"]
    );
    assert_eq!(
        bullets(&shaped(
            "- **[plan](https://example.test/a)** and [t](https://example.test/`y`)"
        )),
        ["plan (https://example.test/a) and t (https://example.test/`y`)"]
    );
}

/// Item 2: a list marker is "-", "*", "•" or "+" and a space, or a number of
/// one or two digits, "." or ")" and a space.
#[test]
fn a_list_marker_needs_its_space_and_at_most_two_digits() {
    for line in ["- a", "* a", "• a", "+ a", "1. a", "12) a", "99. a", "7) a"] {
        assert_eq!(bullets(&shaped(line)), ["a"], "{line:?}");
    }
    for kept in [
        "-5 degrees",
        "+1 from Bob",
        "3.x is end of life",
        "2024. A big year",
        "100. a",
        "1.5 million",
        "*args",
        "•Bob",
        "10)x",
    ] {
        assert_eq!(bullets(&shaped(kept)), [kept], "{kept:?}");
    }
}

/// Item 3: the label is t, l, d, r in order (any case) with only non-letters
/// between, then a character that is not a letter or digit; it may sit in
/// emphasis or a heading; a row that is only the label hands the TL;DR to the
/// next row.
#[test]
fn the_label_is_the_four_letters_then_a_non_letter() {
    for first in ["tldraw shipped v2", "TLDRs are useful", "TL;DRAFT notes"] {
        let view = shaped(&format!("{first}\n- Bob wrote notes."));
        assert!(view.tldr.is_none(), "{first:?}");
        assert_eq!(bullets(&view), [first, "Bob wrote notes."], "{first:?}");
    }
    for first in [
        "**TL;DR:** Alice shipped it.",
        "**TL;DR**: Alice shipped it.",
        "*TL;DR:* Alice shipped it.",
        "## TL;DR: Alice shipped it.",
        "## **TL;DR:** Alice shipped it.",
        "tl;dr Alice shipped it.",
        "TL;DR:   Alice shipped it.",
    ] {
        let view = shaped(&format!("{first}\n- Bob wrote notes."));
        assert_eq!(view.tldr.as_deref(), Some("Alice shipped it."), "{first:?}");
        assert_eq!(bullets(&view), ["Bob wrote notes."], "{first:?}");
    }
    // Emphasis that is the TL;DR's own text stays.
    let view = shaped("TL;DR: *important* thing");
    assert_eq!(view.tldr.as_deref(), Some("*important* thing"));
    // Only the label: the next row is the TL;DR.
    for first in ["## TL;DR", "**TL;DR:**", "TL;DR:", "TL;DR"] {
        let view = shaped(&format!("{first}\n- Alice shipped it.\n- Bob wrote notes."));
        assert_eq!(view.tldr.as_deref(), Some("Alice shipped it."), "{first:?}");
        assert_eq!(bullets(&view), ["Bob wrote notes."], "{first:?}");
    }
}

/// Item 4: half-width katakana, Extension B and later ideographs, Bopomofo,
/// Hangul compatibility jamo and enclosed CJK count half a word each; Claude's
/// own "…" counts like any other character.
#[test]
fn every_chinese_japanese_and_korean_range_counts_half_a_word() {
    for unit in ['ｱ', '\u{20000}', 'ㄅ', 'ㄱ', '㈠', '\u{3134A}'] {
        let row: String = std::iter::repeat_n(unit, 70).collect();
        let view = shaped(&format!("- {row}"));
        let shown = &bullets(&view)[0];
        assert!(shown.ends_with('…'), "{unit:?}");
        // 30 words are 60 half words: 60 characters, then the mark.
        assert_eq!(shown.chars().count(), 61, "{unit:?}");
    }
    // Claude's own "…" is a word: 30 words and a "…" are over the limit.
    let view = shaped(&format!("- {} …", words(30, "w")));
    assert_eq!(bullets(&view), [format!("{}…", words(30, "w"))]);
    // 29 words and a "…" are exactly 30.
    let text = format!("{} …", words(29, "w"));
    assert_eq!(bullets(&shaped(&format!("- {text}"))), [text]);
}

/// Item 5: no row is longer than 300 characters, so text with no spaces still
/// has a limit; a cut ends with "…".
#[test]
fn a_row_is_held_to_three_hundred_characters() {
    let long = "x".repeat(500);
    let shown = &bullets(&shaped(&format!("- {long}")))[0];
    assert_eq!(*shown, format!("{}…", "x".repeat(300)));
    let view = shaped(&format!("TL;DR: {long}\n- Bob."));
    let tldr = view.tldr.expect("a TL;DR");
    assert!(tldr.ends_with('…'));
    assert!(tldr.chars().count() <= 301, "{}", tldr.chars().count());
    // A row of exactly 300 is whole.
    let exact = "y".repeat(300);
    assert_eq!(bullets(&shaped(&format!("- {exact}"))), [exact]);
}
