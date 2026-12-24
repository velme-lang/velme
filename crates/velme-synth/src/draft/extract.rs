//! Finding the one program in a reply (R-DRAFT-01 to R-DRAFT-03). Nothing is repaired (P-3).

use super::{DraftRule, HEADER};
use crate::paste::MAX_REPLY;

/// The program of a reply: a slice of it, so its offsets stay the reply's.
pub(super) struct Program<'a> {
    /// Its text.
    pub(super) text: &'a str,
    /// Where it starts in the reply.
    pub(super) start: usize,
}

/// A fenced block of a reply.
struct Block<'a> {
    /// Where its opening fence starts.
    fence: usize,
    /// Where its content starts.
    content: usize,
    /// How many backticks open it.
    ticks: usize,
    /// Its label.
    label: &'a str,
}

/// How every program starts.
const LANGUAGE: &str = "language:";

/// The program in `reply`, or the rule it breaks and where.
pub(super) fn program(reply: &str) -> Result<Program<'_>, (DraftRule, usize)> {
    if reply.len() > MAX_REPLY {
        return Err((DraftRule::ReplyTooLong, 0));
    }
    let mut open: Option<Block<'_>> = None;
    let mut block: Option<(Block<'_>, usize)> = None;
    // The first line outside a block that starts a program.
    let mut bare: Option<usize> = None;
    let mut at = if reply.starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };
    for line in reply.get(at..).unwrap_or_default().split_inclusive('\n') {
        let start = at;
        at += line.len();
        let fence = fence(line);
        if let Some(opened) = &open {
            if fence.is_some_and(|(ticks, label)| ticks >= opened.ticks && label.is_empty()) {
                block = open.take().map(|opened| (opened, start));
            }
            continue;
        }
        if fence.is_none() && !line.starts_with(LANGUAGE) {
            continue;
        }
        if block.is_some() || bare.is_some() {
            return Err((DraftRule::SeveralPrograms, start));
        }
        match fence {
            Some((ticks, label)) => {
                open = Some(Block {
                    fence: start,
                    content: at,
                    ticks,
                    label,
                });
            }
            None => bare = Some(start),
        }
    }
    let (start, end) = match (open, block, bare) {
        (Some(open), ..) => return Err((DraftRule::UnclosedBlock, open.fence)),
        (None, Some((block, end)), _) if matches!(block.label, "" | "velme") => (block.content, end),
        (None, Some((block, _)), _) => return Err((DraftRule::NoProgram, block.fence)),
        (None, None, Some(start)) => (start, reply.len()),
        (None, None, None) => return Err((DraftRule::NoProgram, 0)),
    };
    let text = reply.get(start..end).unwrap_or_default();
    header(text).map_err(|at| (DraftRule::WrongHeader, start + at))?;
    Ok(Program { text, start })
}

/// The backticks of a fence line and its label. A line with more backticks after them is text, such as "```x``` runs".
fn fence(line: &str) -> Option<(usize, &str)> {
    let unindented = line.trim_start_matches(' ');
    let label = unindented.trim_start_matches('`');
    let ticks = unindented.len() - label.len();
    (line.len() - unindented.len() <= 3 && ticks >= 3 && !label.contains('`')).then(|| (ticks, label.trim()))
}

/// Where the first line of `program` that isn't blank or a comment is: `Ok` if it is [`HEADER`], `Err` if not.
pub(super) fn header(program: &str) -> Result<usize, usize> {
    let mut at = 0;
    for line in program.split_inclusive('\n') {
        let text = line.trim();
        if !text.is_empty() && !text.starts_with('#') {
            return if line.trim_end() == HEADER { Ok(at) } else { Err(at) };
        }
        at += line.len();
    }
    Err(0)
}
