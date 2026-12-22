//! 2-way and diff3 Git merge conflict block parser (`DEV-19-17`).

use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictBlock {
    pub block_id: usize,
    pub start_line: usize,
    pub end_line: usize,
    pub ours_label: String,
    pub theirs_label: String,
    pub ours_text: String,
    pub theirs_text: String,
    pub byte_start: usize,
    pub byte_end: usize,
}

impl ConflictBlock {
    pub fn to_json(&self) -> Value {
        json!({
            "blockId": self.block_id,
            "startLine": self.start_line,
            "endLine": self.end_line,
            "oursLabel": self.ours_label,
            "theirsLabel": self.theirs_label,
            "oursText": self.ours_text,
            "theirsText": self.theirs_text,
            "byteStart": self.byte_start,
            "byteEnd": self.byte_end,
        })
    }
}

pub fn parse_conflict_blocks(text: &str) -> Vec<ConflictBlock> {
    let mut blocks = Vec::new();
    let mut offset = 0usize;

    enum State {
        None,
        Ours {
            start_line: usize,
            byte_start: usize,
            ours_label: String,
            ours: String,
        },
        Base {
            start_line: usize,
            byte_start: usize,
            ours_label: String,
            ours: String,
        },
        Theirs {
            start_line: usize,
            byte_start: usize,
            ours_label: String,
            ours: String,
            theirs: String,
        },
    }

    let mut state = State::None;
    for (line_no, raw_line) in (1usize..).zip(text.split_inclusive('\n')) {
        let trimmed = raw_line.trim_end_matches(['\r', '\n']);
        let next_offset = offset + raw_line.len();
        state = match state {
            State::None => {
                if let Some(rest) = trimmed.strip_prefix("<<<<<<<") {
                    State::Ours {
                        start_line: line_no,
                        byte_start: offset,
                        ours_label: rest.trim().to_string(),
                        ours: String::new(),
                    }
                } else {
                    State::None
                }
            }
            State::Ours { start_line, byte_start, ours_label, mut ours } => {
                if trimmed.starts_with("|||||||") {
                    State::Base { start_line, byte_start, ours_label, ours }
                } else if trimmed == "=======" {
                    State::Theirs { start_line, byte_start, ours_label, ours, theirs: String::new() }
                } else {
                    ours.push_str(raw_line);
                    State::Ours { start_line, byte_start, ours_label, ours }
                }
            }
            State::Base { start_line, byte_start, ours_label, ours } => {
                if trimmed == "=======" {
                    State::Theirs { start_line, byte_start, ours_label, ours, theirs: String::new() }
                } else {
                    State::Base { start_line, byte_start, ours_label, ours }
                }
            }
            State::Theirs { start_line, byte_start, ours_label, ours, mut theirs } => {
                if let Some(rest) = trimmed.strip_prefix(">>>>>>>") {
                    blocks.push(ConflictBlock {
                        block_id: blocks.len() + 1,
                        start_line,
                        end_line: line_no,
                        ours_label,
                        theirs_label: rest.trim().to_string(),
                        ours_text: ours,
                        theirs_text: theirs,
                        byte_start,
                        byte_end: next_offset,
                    });
                    State::None
                } else {
                    theirs.push_str(raw_line);
                    State::Theirs { start_line, byte_start, ours_label, ours, theirs }
                }
            }
        };
        offset = next_offset;
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_two_way_and_diff3_conflicts() {
        let src = "a = 1\n<<<<<<< HEAD\nx = 2\n||||||| base\nx = 0\n=======\nx = 3\n>>>>>>> feat\nb = 4\n";
        let blocks = parse_conflict_blocks(src);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].ours_label, "HEAD");
        assert_eq!(blocks[0].theirs_label, "feat");
        assert_eq!(blocks[0].ours_text, "x = 2\n");
        assert_eq!(blocks[0].theirs_text, "x = 3\n");
    }
}
