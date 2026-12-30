//! The members met on a network, a line for each: how such lines are read, and which of them are kept.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use estafette::crypto::KEY_LEN;
use estafette::keys::decode_key_bytes;
use estafette::shown_card::{KEPT_LINE_START, LONGEST_KEPT_LINE_BYTES, MOST_MEMBERS_REMEMBERED};
use serde::Deserialize;

const LINE_END: u8 = b'\n';

/// What a text of such lines tells.
pub struct LinesRead {
    pub members: MetMembers,
    /// How many lines are none of a member, an empty one being no line.
    pub passed_over: usize,
}

/// The members met on one network, each once and at the most `MOST_MEMBERS_REMEMBERED` of them, the one heard last first.
pub struct MetMembers {
    members: Vec<MetMember>,
}

/// One member as it was last heard.
#[derive(Clone)]
struct MetMember {
    key: [u8; KEY_LEN],
    heard_at: u64,
    /// The line that tells of it as it came, without its end.
    line: String,
}

/// All that is read of a line.
#[derive(Deserialize)]
struct KeyAndTime {
    key: String,
    heard_at: u64,
}

impl LinesRead {
    /// Reads each line by itself.
    pub fn of(text: &[u8]) -> Self {
        let (of_members, of_none): (Vec<_>, Vec<_>) = text
            .split(|byte| *byte == LINE_END)
            .filter(|line| !line.is_empty())
            .map(MetMember::of_line)
            .partition(Option::is_some);
        Self {
            members: MetMembers {
                members: members_kept(of_members.into_iter().flatten()),
            },
            passed_over: of_none.len(),
        }
    }
}

impl MetMembers {
    /// These members and the handed ones, a handed line taking the place of one here only where it was heard later.
    pub fn with(self, handed: &Self) -> Self {
        Self {
            members: members_kept(self.members.into_iter().chain(handed.members.clone())),
        }
    }

    /// The line of each member as it came, with its line end.
    pub fn text(&self) -> String {
        self.members
            .iter()
            .flat_map(|member| member.line.chars().chain([char::from(LINE_END)]))
            .collect()
    }
}

impl MetMember {
    /// The member the line tells of, none where it is too long or no JSON object with a key and a time.
    fn of_line(line: &[u8]) -> Option<Self> {
        let line = str::from_utf8(line)
            .ok()
            .filter(|line| line.len() <= LONGEST_KEPT_LINE_BYTES)
            .filter(|line| line.trim_start().starts_with(KEPT_LINE_START))?;
        let KeyAndTime { key, heard_at } = serde_json::from_str(line).ok()?;
        Some(Self {
            key: decode_key_bytes(&key).ok()?,
            heard_at,
            line: line.to_owned(),
        })
    }
}

/// Each member by its line heard last, the first of those heard at the same time, without the members longest silent past `MOST_MEMBERS_REMEMBERED`.
fn members_kept(members: impl IntoIterator<Item = MetMember>) -> Vec<MetMember> {
    let mut latest: BTreeMap<[u8; KEY_LEN], MetMember> = BTreeMap::new();
    for member in members {
        match latest.get(&member.key) {
            Some(kept) if kept.heard_at >= member.heard_at => {}
            Some(_) | None => {
                latest.insert(member.key, member);
            }
        }
    }
    let mut latest: Vec<MetMember> = latest.into_values().collect();
    latest.sort_by_key(|member| Reverse(member.heard_at));
    latest.truncate(MOST_MEMBERS_REMEMBERED);
    latest
}
