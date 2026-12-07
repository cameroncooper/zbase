//! The ladder shown in place of a link preview for GitHub stacks of pull requests.

use crate::domain::github_pr::{
    GithubPrPreview, GithubPrState, GithubPrStatus, GithubReviewState, GithubStackMembers,
    GithubStackPreview,
};
use crate::views::github_pr_preview::{
    CHANGES_ICON, CHECK_ICON, COMMENT_ICON, EYE_ICON, MAX_WIDTH, MERGED_ICON, RUNNING_ICON, Tone,
    X_ICON, chip, diff_stat, merged_colors, plural, skeleton, updating_indicator,
};
use crate::views::typography;
use crate::views::{
    accent, border, danger, icon_asset, link, main_bg, mono_font_family, panel_alt_bg, success,
    text_primary, text_secondary,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, ClickEvent, CursorStyle, Div, InteractiveElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px, rgb,
};

const STACK_ICON: &str = "assets/icons/layers.svg";
const ROW_HEIGHT: f32 = 22.;
const RAIL_WIDTH: f32 = 12.;
const DOT: f32 = 8.;

/// Where a ladder row sits, so the connector line starts and stops at the dots.
#[derive(Clone, Copy, PartialEq)]
enum RailPosition {
    Top,
    Middle,
    Base,
}

/// Callers add the element id, click and hover handlers for the whole card.
/// `on_open_pr` builds the click handler for a PR row from that PR's URL; it
/// should stop propagation so the card's own click does not also fire.
pub fn render_github_stack_preview<L>(
    preview: &GithubStackPreview,
    on_open_pr: impl Fn(String) -> L,
) -> Div
where
    L: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
{
    let bar_color = bar_color(preview);
    let site_row = div()
        .flex()
        .items_center()
        .gap_1p5()
        .text_size(typography::caption())
        .text_color(rgb(text_secondary()))
        .child(icon_asset(
            STACK_ICON,
            12.,
            if bar_color == accent() {
                text_secondary()
            } else {
                bar_color
            },
        ))
        .child(format!(
            "{} · Stack #{}",
            preview.stack.repo_label(),
            preview.stack.number
        ));

    div()
        .w_full()
        .max_w(px(MAX_WIDTH))
        .border_l_2()
        .border_color(rgb(bar_color))
        .pl_2()
        .py_0p5()
        .flex()
        .flex_col()
        .gap_0p5()
        .child(site_row)
        .map(|card| match &preview.members {
            Some(members) => card
                .child(ladder(preview, members, on_open_pr))
                .child(summary_chips(members, preview.refreshing)),
            None if preview.needs_auth => card.child(
                div()
                    .text_size(typography::caption())
                    .text_color(rgb(link()))
                    .child("Run `gh auth login` to see this stack"),
            ),
            None => card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .py_1()
                    .child(skeleton(260., 12.))
                    .child(skeleton(220., 12.))
                    .child(skeleton(180., 12.)),
            ),
        })
}

fn bar_color(preview: &GithubStackPreview) -> u32 {
    let Some(members) = &preview.members else {
        return if preview.needs_auth {
            text_secondary()
        } else {
            accent()
        };
    };
    let states: Vec<_> = members.prs.iter().map(state).collect();
    if states
        .iter()
        .any(|state| matches!(state, Some(GithubPrState::Open | GithubPrState::Draft)))
    {
        success()
    } else if states.contains(&None) {
        accent()
    } else if !states.is_empty() && states.iter().all(|s| *s == Some(GithubPrState::Merged)) {
        merged_colors().0
    } else {
        text_secondary()
    }
}

fn state(pr: &GithubPrPreview) -> Option<GithubPrState> {
    pr.status.as_ref().map(|status| status.state)
}

fn ladder<L>(
    preview: &GithubStackPreview,
    members: &GithubStackMembers,
    on_open_pr: impl Fn(String) -> L,
) -> Div
where
    L: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
{
    // Merged PRs at the bottom of the stack fold into one row above the base.
    let merged = members
        .prs
        .iter()
        .take_while(|pr| state(pr) == Some(GithubPrState::Merged))
        .count();
    let (merged_prs, open_prs) = members.prs.split_at(merged);
    let mut rows = Vec::new();
    for pr in open_prs.iter().rev() {
        let url = format!(
            "https://github.com/{}/{}/pull/{}",
            preview.stack.owner, preview.stack.repo, pr.pr.number
        );
        rows.push(
            div()
                .id(("github-stack-pr", pr.pr.number as usize))
                .on_click(on_open_pr(url))
                .cursor(CursorStyle::PointingHand)
                .rounded(px(4.))
                .hover(|row| row.bg(rgb(panel_alt_bg())))
                .child(pr_row(pr, rail_position(rows.is_empty()))),
        );
    }
    let ladder = div().flex().flex_col().mt_0p5().children(rows);
    let ladder = if merged_prs.is_empty() {
        ladder
    } else {
        let numbers: Vec<_> = merged_prs.iter().map(|pr| pr.pr.number).collect();
        let label = if numbers.len() <= 3 {
            let list: Vec<_> = numbers.iter().map(|n| format!("#{n}")).collect();
            format!("{} merged", list.join(", "))
        } else {
            format!("{} merged", numbers.len())
        };
        let position = rail_position(open_prs.is_empty());
        ladder.child(
            row(rail(position, filled_dot(merged_colors().0))).child(
                div()
                    .text_size(typography::caption())
                    .text_color(rgb(text_secondary()))
                    .child(label),
            ),
        )
    };
    ladder.child(
        row(rail(RailPosition::Base, hollow_dot())).child(
            div()
                .text_size(typography::caption())
                .font_family(mono_font_family())
                .text_color(rgb(text_secondary()))
                .child(members.base.clone()),
        ),
    )
}

fn rail_position(first: bool) -> RailPosition {
    if first {
        RailPosition::Top
    } else {
        RailPosition::Middle
    }
}

fn pr_row(pr: &GithubPrPreview, position: RailPosition) -> Div {
    let status = pr.status.as_ref();
    let dot_color = match state(pr) {
        None => panel_alt_bg(),
        Some(GithubPrState::Open) => success(),
        Some(GithubPrState::Draft) => text_secondary(),
        Some(GithubPrState::Merged) => merged_colors().0,
        Some(GithubPrState::Closed) => danger(),
    };
    row(rail(position, filled_dot(dot_color)))
        .child(
            div()
                .flex_shrink_0()
                .text_size(typography::caption())
                .font_family(mono_font_family())
                .text_color(rgb(text_secondary()))
                .child(format!("#{}", pr.pr.number)),
        )
        .map(|row| match status {
            Some(status) => row
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_size(typography::body())
                        .text_color(rgb(text_primary()))
                        .child(status.title.clone()),
                )
                .child(row_stats(status)),
            None => row.child(div().flex_1().child(skeleton(200., 10.))),
        })
}

fn row(rail: Div) -> Div {
    div()
        .h(px(ROW_HEIGHT))
        .min_w(px(0.))
        .flex()
        .items_center()
        .gap_2()
        .pr_1()
        .child(rail)
}

/// A dot on the vertical line that joins every row down to the base.
fn rail(position: RailPosition, dot: Div) -> Div {
    let half = ROW_HEIGHT / 2.;
    let line = div()
        .absolute()
        .left(px((RAIL_WIDTH - 1.) / 2.))
        .w(px(1.))
        .bg(rgb(border()))
        .top(px(if position == RailPosition::Top {
            half
        } else {
            0.
        }))
        .bottom(px(if position == RailPosition::Base {
            half + DOT / 2.
        } else {
            0.
        }));
    div()
        .relative()
        .flex_shrink_0()
        .w(px(RAIL_WIDTH))
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .child(line)
        .child(dot)
}

fn filled_dot(color: u32) -> Div {
    div().size(px(DOT)).rounded_full().bg(rgb(color))
}

fn hollow_dot() -> Div {
    div()
        .size(px(DOT))
        .rounded_full()
        .border_1()
        .border_color(rgb(text_secondary()))
        .bg(rgb(main_bg()))
}

fn row_stats(status: &GithubPrStatus) -> Div {
    let active = matches!(status.state, GithubPrState::Open | GithubPrState::Draft);
    let checks = &status.checks;
    let check_stat = if checks.failed > 0 {
        Some((X_ICON, checks.failed, Tone::Bad))
    } else if checks.running > 0 {
        Some((RUNNING_ICON, checks.running, Tone::Waiting))
    } else if checks.passed > 0 {
        Some((CHECK_ICON, checks.passed, Tone::Good))
    } else {
        None
    };
    let (review_icon, review_tone) = match status.review {
        GithubReviewState::Approved => (CHECK_ICON, Tone::Good),
        GithubReviewState::ChangesRequested => (CHANGES_ICON, Tone::Bad),
        GithubReviewState::ReviewRequired | GithubReviewState::NoReviews => {
            (EYE_ICON, Tone::Neutral)
        }
    };
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap_1p5()
        .text_size(typography::caption())
        .when(active && status.details_loaded, |stats| {
            stats
                .when_some(check_stat, |stats, (icon, count, tone)| {
                    let color = tone.colors().0;
                    stats.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_0p5()
                            .text_color(rgb(color))
                            .child(icon_asset(icon, 11., color))
                            .child(count.to_string()),
                    )
                })
                .child(icon_asset(review_icon, 11., review_tone.colors().0))
        })
        .child(diff_stat(
            compact(status.additions),
            compact(status.deletions),
        ))
}

fn summary_chips(members: &GithubStackMembers, refreshing: bool) -> Div {
    let statuses: Option<Vec<&GithubPrStatus>> =
        members.prs.iter().map(|pr| pr.status.as_ref()).collect();
    let row = div().flex().flex_wrap().items_center().gap_1p5().mt_0p5();
    let loading = |row: Div| row.child(skeleton(110., 20.)).child(skeleton(90., 20.));
    let Some(statuses) = statuses else {
        return loading(row);
    };
    let open: Vec<_> = statuses
        .iter()
        .filter(|status| matches!(status.state, GithubPrState::Open | GithubPrState::Draft))
        .collect();
    if open.iter().any(|status| !status.details_loaded) {
        return loading(row);
    }
    let additions: u32 = statuses.iter().map(|status| status.additions).sum();
    let deletions: u32 = statuses.iter().map(|status| status.deletions).sum();
    let all_merged = !statuses.is_empty()
        && statuses
            .iter()
            .all(|status| status.state == GithubPrState::Merged);

    let row = if all_merged {
        row.child(chip(
            MERGED_ICON,
            plural(statuses.len() as u32, "PR merged", "PRs merged"),
            Tone::Merged,
        ))
    } else {
        let failing = open.iter().filter(|s| s.checks.failed > 0).count() as u32;
        let running = open.iter().filter(|s| s.checks.running > 0).count() as u32;
        let any_checks = open.iter().any(|s| s.checks.total() > 0);
        let checks_chip = if failing > 0 {
            Some(chip(
                X_ICON,
                plural(failing, "PR failing checks", "PRs failing checks"),
                Tone::Bad,
            ))
        } else if running > 0 {
            Some(chip(
                RUNNING_ICON,
                plural(running, "PR running checks", "PRs running checks"),
                Tone::Waiting,
            ))
        } else if any_checks {
            Some(chip(CHECK_ICON, "All checks passed", Tone::Good))
        } else {
            None
        };
        let approved = open
            .iter()
            .filter(|s| s.review == GithubReviewState::Approved)
            .count();
        let approvals_chip = (!open.is_empty()).then(|| {
            let (icon, tone) = if approved == open.len() {
                (CHECK_ICON, Tone::Good)
            } else {
                (EYE_ICON, Tone::Neutral)
            };
            chip(icon, format!("{approved} of {} approved", open.len()), tone)
        });
        let unresolved: u32 = open.iter().map(|s| s.unresolved_threads).sum();
        let more = if open.iter().all(|s| s.threads_complete) {
            ""
        } else {
            "+"
        };
        row.when_some(checks_chip, ParentElement::child)
            .when_some(approvals_chip, ParentElement::child)
            .when(unresolved > 0, |row| {
                row.child(chip(
                    COMMENT_ICON,
                    format!("{unresolved}{more} unresolved"),
                    Tone::Waiting,
                ))
            })
    };
    row.child(diff_stat(compact(additions), compact(deletions)))
        .when(refreshing, |row| row.child(updating_indicator()))
}

/// `999`, `1k`, `2.1k`, `12.3k`.
fn compact(n: u32) -> String {
    if n <= 999 {
        return n.to_string();
    }
    let thousands = format!("{:.1}", f64::from(n) / 1000.);
    format!("{}k", thousands.trim_end_matches(".0"))
}

#[cfg(test)]
mod tests {
    use super::compact;

    #[test]
    fn compacts_large_diff_counts() {
        assert_eq!(compact(999), "999");
        assert_eq!(compact(1000), "1k");
        assert_eq!(compact(2149), "2.1k");
        assert_eq!(compact(12_345), "12.3k");
    }
}
