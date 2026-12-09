//! Tool results in extract prompts (`[jobs] tool_result_keep`): sent whole,
//! cut to their start and end around a marker, or left out as a marker. Only
//! the prompt changes: stored turns and quote checks use the full text.

use crate::collect::privacy::MAX_TURN_BYTES;
use crate::config::ToolResults;
use crate::extract::PartTurn;
use crate::model::Author;

/// A result is cut only when it saves more than this many chars beyond what is
/// kept at both ends.
const MIN_LEFT_OUT: usize = 200;

/// Whether a tool turn's text starts the way collect renders a call: a tool
/// name, a space and JSON input, or `apply_patch` with its raw input.
pub fn is_call(text: &str) -> bool {
    if text.starts_with("apply_patch ") {
        return true;
    }

    let Some((name, input)) = text.split_once(' ') else {
        return false;
    };

    !name.is_empty()
        && !name.chars().any(char::is_whitespace)
        && (input.starts_with('{') || input.starts_with('['))
}

/// Whether `turn` is a later chunk of a turn collect split at
/// `MAX_TURN_BYTES`, with `previous` the turn stored right before it.
pub fn continues_split(previous: &PartTurn, turn: &PartTurn) -> bool {
    let Some(first) = turn.text.chars().next() else {
        return false;
    };

    previous.author == turn.author
        && previous.at == turn.at
        && previous.text.len() + first.len_utf8() > MAX_TURN_BYTES
}

/// The note that stands in for `chars` chars of tool output.
pub fn left_out_note(chars: usize) -> String {
    format!("[ck: {chars} chars of tool output left out]")
}

pub fn marker(left_out: usize) -> String {
    format!("\n{}\n", left_out_note(left_out))
}

/// The first and last `keep` chars of `text` around a marker, when `text` is
/// longer than `2 * keep + 200` chars; `None` keeps it whole.
pub fn cut_tool_result(text: &str, keep: usize) -> Option<String> {
    if keep == 0 {
        return None;
    }

    let chars = text.chars().count();
    if chars <= 2 * keep + MIN_LEFT_OUT {
        return None;
    }

    let head_end = text
        .char_indices()
        .nth(keep)
        .map_or(text.len(), |(index, _)| index);
    let tail_start = text
        .char_indices()
        .nth(chars - keep)
        .map_or(text.len(), |(index, _)| index);

    Some(format!(
        "{}{}{}",
        &text[..head_end],
        marker(chars - 2 * keep),
        &text[tail_start..]
    ))
}

/// Whether `turn` is a call: the class of the split turn it continues, else
/// read from its own text.
pub fn class_after(previous: Option<(&PartTurn, bool)>, turn: &PartTurn) -> bool {
    match previous {
        Some((previous, call)) if continues_split(previous, turn) => call,
        _ => is_call(&turn.text),
    }
}

/// Sets `shown` on the tool results among consecutive stored `turns` that
/// `tool_results` changes. `before` is the class `turns[0]` takes when it
/// continues a split turn stored before the slice.
pub fn mark_shown(turns: &mut [PartTurn], before: Option<bool>, tool_results: ToolResults) {
    let mut previous_call = false;
    for index in 0..turns.len() {
        let call = match index {
            0 => before.unwrap_or_else(|| is_call(&turns[0].text)),
            _ => class_after(Some((&turns[index - 1], previous_call)), &turns[index]),
        };
        set_shown(&mut turns[index], call, tool_results);
        previous_call = call;
    }
}

/// Cuts `turn`, or replaces it with a note, when it is a tool result; user,
/// assistant and call turns stay whole.
pub fn set_shown(turn: &mut PartTurn, call: bool, tool_results: ToolResults) {
    if turn.author != Author::Tool || call {
        return;
    }

    turn.shown = match tool_results {
        ToolResults::Whole => None,
        ToolResults::Cut(keep) => cut_tool_result(&turn.text, keep),
        ToolResults::LeftOut => Some(left_out_note(turn.text.chars().count())),
    };
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;

    use super::*;
    use crate::extract::PartTurn;
    use crate::model::Author;

    fn ts(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn turn(turn: i64, author: Author, at: &str, text: String) -> PartTurn {
        PartTurn {
            turn,
            author,
            at: Some(ts(at)),
            text,
            shown: None,
        }
    }

    #[test]
    fn calls_are_recognized() {
        for call in [
            "Bash {\"command\":\"ls\"}",
            "Write [1]",
            "mcp__x__y {}",
            "apply_patch *** Begin Patch",
            "word {",
        ] {
            assert!(is_call(call), "{call}");
        }
        for result in ["a.txt", "{\"x\":1}", "Error: no", "", " {", "two\nwords {"] {
            assert!(!is_call(result), "{result:?}");
        }
    }

    #[test]
    fn cut_keeps_head_marker_tail() {
        let whole = "a".repeat(2_200);
        assert_eq!(cut_tool_result(&whole, 1_000), None);
        assert_eq!(cut_tool_result(&whole, 0), None);

        let text = format!(
            "{}{}{}",
            "h".repeat(1_000),
            "m".repeat(201),
            "t".repeat(1_000)
        );
        let cut = cut_tool_result(&text, 1_000).unwrap();
        assert_eq!(
            cut,
            format!(
                "{}\n[ck: 201 chars of tool output left out]\n{}",
                "h".repeat(1_000),
                "t".repeat(1_000)
            )
        );

        let long = "x".repeat(50_000);
        let cut = cut_tool_result(&long, 1_000).unwrap();
        assert!(
            cut.contains("[ck: 48000 chars of tool output left out]"),
            "{cut}"
        );
        assert_eq!(cut.chars().count(), 2_000 + marker(48_000).chars().count());
    }

    #[test]
    fn cut_moves_to_char_boundaries() {
        let text = format!(
            "{}{}{}",
            "é".repeat(1_100),
            "ü".repeat(500),
            "日".repeat(1_100)
        );

        let cut = cut_tool_result(&text, 1_000).unwrap();

        assert!(cut.starts_with(&"é".repeat(1_000)));
        assert!(cut.ends_with(&"日".repeat(1_000)));
        assert!(
            cut.contains("[ck: 700 chars of tool output left out]"),
            "{cut}"
        );
    }

    #[test]
    fn split_chunk_takes_the_class_it_continues() {
        let at = "2026-12-01T10:00:00Z";
        let head = format!("Write {{\"content\":\"{}", "a".repeat(65_535 - 18));
        assert_eq!(head.len(), 65_535);
        let first = turn(0, Author::Tool, at, head);
        let second = turn(1, Author::Tool, at, format!("é{}", "b".repeat(5_000)));

        assert!(continues_split(&first, &second));
        let mut turns = vec![first.clone(), second.clone()];
        mark_shown(&mut turns, None, ToolResults::Cut(1_000));
        assert_eq!(turns[0].shown, None);
        assert_eq!(turns[1].shown, None);

        let full = turn(
            0,
            Author::Tool,
            at,
            format!("Write {{{}", "a".repeat(65_536 - 7)),
        );
        assert_eq!(full.text.len(), 65_536);
        let next = turn(1, Author::Tool, at, "b".repeat(5_000));
        assert!(continues_split(&full, &next));

        let other_time = turn(1, Author::Tool, "2026-12-01T10:00:01Z", "b".repeat(5_000));
        assert!(!continues_split(&first, &other_time));
        let mut turns = vec![first, other_time];
        mark_shown(&mut turns, None, ToolResults::Cut(1_000));
        assert!(turns[1].shown.is_some());

        let mut alone = vec![second];
        mark_shown(&mut alone, Some(true), ToolResults::Cut(1_000));
        assert_eq!(alone[0].shown, None);
        mark_shown(&mut alone, None, ToolResults::Cut(1_000));
        assert!(alone[0].shown.is_some());
    }

    #[test]
    fn user_and_assistant_turns_are_never_cut() {
        let at = "2026-12-01T10:00:00Z";
        let mut turns = vec![
            turn(0, Author::User, at, "u".repeat(50_000)),
            turn(1, Author::Assistant, at, "a".repeat(50_000)),
            turn(2, Author::Tool, at, "t".repeat(50_000)),
        ];

        mark_shown(&mut turns, None, ToolResults::Cut(1_000));

        assert_eq!(turns[0].shown, None);
        assert_eq!(turns[1].shown, None);
        assert!(turns[2].shown.is_some());
    }

    #[test]
    fn left_out_results_become_markers() {
        let at = "2026-12-01T10:00:00Z";
        let mut turns = vec![
            turn(0, Author::User, at, "u".repeat(5_000)),
            turn(1, Author::Assistant, at, "a".repeat(5_000)),
            turn(2, Author::Tool, at, "Bash {\"command\":\"ls\"}".to_string()),
            turn(3, Author::Tool, at, "a.txt".to_string()),
            turn(4, Author::Tool, at, "Error [E0425]: x".to_string()),
            turn(5, Author::Tool, at, "Bash".to_string()),
            turn(6, Author::Tool, at, String::new()),
        ];

        mark_shown(&mut turns, None, ToolResults::LeftOut);

        let shown: Vec<Option<&str>> = turns.iter().map(|turn| turn.shown.as_deref()).collect();
        assert_eq!(
            shown,
            vec![
                None,
                None,
                None,
                Some("[ck: 5 chars of tool output left out]"),
                None,
                Some("[ck: 4 chars of tool output left out]"),
                Some("[ck: 0 chars of tool output left out]"),
            ]
        );
        assert_eq!(left_out_note(5), "[ck: 5 chars of tool output left out]");
    }

    #[test]
    fn split_results_are_left_out_piece_by_piece() {
        let at = "2026-12-01T10:00:00Z";
        let result_head = turn(0, Author::Tool, at, "r".repeat(65_535));
        let continuation = turn(1, Author::Tool, at, format!("é{}", "b".repeat(5_000)));
        assert!(continues_split(&result_head, &continuation));
        let mut turns = vec![result_head, continuation.clone()];
        mark_shown(&mut turns, None, ToolResults::LeftOut);
        assert_eq!(
            turns[0].shown.as_deref(),
            Some("[ck: 65535 chars of tool output left out]")
        );
        assert_eq!(
            turns[1].shown.as_deref(),
            Some("[ck: 5001 chars of tool output left out]")
        );

        let call_head = format!("Write {{\"content\":\"{}", "a".repeat(65_535 - 18));
        assert_eq!(call_head.len(), 65_535);
        let mut turns = vec![turn(0, Author::Tool, at, call_head), continuation.clone()];
        mark_shown(&mut turns, None, ToolResults::LeftOut);
        assert_eq!(turns[0].shown, None);
        assert_eq!(turns[1].shown, None);

        let mut alone = vec![continuation];
        mark_shown(&mut alone, Some(false), ToolResults::LeftOut);
        assert_eq!(
            alone[0].shown.as_deref(),
            Some("[ck: 5001 chars of tool output left out]")
        );
    }
}
