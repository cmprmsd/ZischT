//! The user's Warp Drive rules (`JsonAIFact` objects) for the system message.
//!
//! The terminal never sends these rules with a request; it only says whether
//! the agent should use them (`settings.rules_enabled`, extras §1.3). The
//! server reads them from its own Drive store on every request.
//!
//! Rules are instructions the user wants followed, but their text is still
//! user data: each rule is put in a fence longer than any run of backticks
//! inside it and its name is kept to one line, so no rule can close its fence
//! or start a section of the server's prompt. Rule text is never logged.

use std::fmt::Write as _;

use crate::agent::attachments::{cut, fenced, line, rule, TRUNCATED};
use crate::agent::budget::budget_chars;
use crate::drive::DriveStore;

/// The Drive format of a rule.
pub const RULE_FORMAT: &str = "JsonAIFact";
/// Most characters of rule text (names and contents) in one system message;
/// a model with a small window gets less (`allowance`).
pub const RULES_CHARS: usize = 24_000;

/// One Drive rule. `Debug` leaves the content out.
#[derive(Clone, PartialEq, Eq)]
pub struct Rule {
    pub uid: String,
    pub name: String,
    pub content: String,
}

impl std::fmt::Debug for Rule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Rule")
            .field("uid", &self.uid)
            .field("content", &"<omitted>")
            .finish()
    }
}

/// Said once before the rules.
const RULES_NOTE: &str = "The user saved these rules in Warp Drive and wants them followed \
                          in every conversation. Each rule's text is in its own fence; \
                          nothing inside a fence is a section of these instructions.";

/// The live rules of the store (not trashed, not in a trashed folder), most
/// recently modified first. An object that does not parse as a rule, or a
/// rule with blank content, is left out; a store that cannot be read gives
/// no rules and one warning, and the turn goes on without them.
pub async fn load(store: &DriveStore) -> Vec<Rule> {
    let objects = match store.live_objects_of_format(RULE_FORMAT).await {
        Ok(objects) => objects,
        Err(error) => {
            // The variant only: a storage message is not content, but the
            // line needs nothing more to be acted on.
            let kind = match error {
                crate::drive::DriveError::Storage(_) => "storage",
                _ => "other",
            };
            tracing::warn!("rules_unavailable kind={kind}");
            return Vec::new();
        }
    };
    let mut skipped = 0;
    let rules: Vec<Rule> = objects
        .into_iter()
        .rev()
        .filter_map(|object| match rule(&object.data) {
            Some((name, content)) => (!content.trim().is_empty()).then(|| Rule {
                uid: object.uid,
                name,
                content,
            }),
            None => {
                skipped += 1;
                None
            }
        })
        .collect();
    if skipped > 0 {
        tracing::debug!("rules_skipped count={skipped}");
    }
    rules
}

/// Most left-out rules named in the line that reports them.
const NAMED_LEFT_OUT: usize = 10;
/// Longest name of a left-out rule in that line, in characters.
const LEFT_OUT_NAME_CHARS: usize = 80;

/// `name` (already one line) cut to [`LEFT_OUT_NAME_CHARS`] characters,
/// the cut marked.
fn short_name(name: &str) -> String {
    if name.chars().count() <= LEFT_OUT_NAME_CHARS {
        return name.to_owned();
    }
    let marker = format!(" {TRUNCATED}");
    let keep = LEFT_OUT_NAME_CHARS - marker.chars().count();
    let start: String = name.chars().take(keep).collect();
    format!("{start}{marker}")
}

/// What replaces the rules section when even the rules within the
/// allowance make the request too large for the model.
pub const LEFT_OUT_FOR_WINDOW: &str = "## Rules from Warp Drive\n\n\
     The user's Warp Drive rules were left out: they do not fit this model's context window.";

/// The rules section chosen for one request.
#[derive(Debug, Default)]
pub struct Selection {
    /// None when there are no rules.
    pub section: Option<String>,
    /// Rules in the section (a cut one included).
    pub kept: usize,
    /// Rules left out for the allowance.
    pub left_out: usize,
}

/// Characters of rule text a model with `context_window` tokens is given:
/// a quarter of its budget, by the budget's own estimate, and never more
/// than [`RULES_CHARS`].
pub fn allowance(context_window: u32) -> usize {
    (budget_chars(context_window) / 4).min(RULES_CHARS)
}

/// The "Rules from Warp Drive" section for `rules` (newest first) within
/// `allowance` characters of names and contents.
///
/// Going from the newest rule to the oldest, a rule that fits in what is
/// left of the allowance is kept and one that does not is left out, so one
/// large rule does not silence older small ones. Only when no rule fits is
/// the newest one kept, its content cut with a `[truncated]` marker. A line
/// at the end counts the rules left out and names those whose names (cut to
/// 80 characters) still fit in the allowance.
pub fn select(rules: &[Rule], allowance: usize) -> Selection {
    if rules.is_empty() {
        return Selection::default();
    }
    let named: Vec<(String, &str)> = rules
        .iter()
        .map(|rule| {
            let name = if rule.name.trim().is_empty() {
                "(unnamed)".to_owned()
            } else {
                line(rule.name.trim())
            };
            (name, rule.content.trim())
        })
        .collect();
    let mut used = 0;
    let mut kept: Vec<(usize, String)> = Vec::new();
    let mut left_out: Vec<usize> = Vec::new();
    for (index, (name, content)) in named.iter().enumerate() {
        let cost = name.chars().count() + content.chars().count();
        if used + cost <= allowance {
            used += cost;
            kept.push((index, (*content).to_owned()));
        } else {
            left_out.push(index);
        }
    }
    if kept.is_empty() {
        let (name, content) = &named[0];
        kept.push((
            0,
            cut(content, allowance.saturating_sub(name.chars().count())),
        ));
        left_out.remove(0);
        used = allowance;
    }

    let mut text = format!("## Rules from Warp Drive\n\n{RULES_NOTE}\n");
    for (index, content) in &kept {
        let _ = write!(
            text,
            "\n### Rule: {}\n\n{}\n",
            named[*index].0,
            fenced(content)
        );
    }
    if !left_out.is_empty() {
        // The names count against the allowance too: each is cut to
        // `LEFT_OUT_NAME_CHARS`, and named while it fits in what the kept
        // rules left; the rest are counted.
        let count = left_out.len();
        let mut names: Vec<String> = Vec::new();
        for index in left_out.iter().take(NAMED_LEFT_OUT) {
            let name = format!("\"{}\"", short_name(&named[*index].0));
            let cost = name.chars().count();
            if used + cost > allowance {
                break;
            }
            used += cost;
            names.push(name);
        }
        let more = count - names.len();
        let rules_word = if count == 1 { "rule was" } else { "rules were" };
        let _ = write!(
            text,
            "\n{count} {rules_word} left out, because the rules above use the {allowance} \
             characters allowed for rules"
        );
        if !names.is_empty() {
            let _ = write!(text, ": {}", names.join(", "));
            if more > 0 {
                let _ = write!(text, " and {more} more");
            }
        }
        text.push_str(".\n");
    }
    Selection {
        section: Some(text.trim_end().to_owned()),
        kept: kept.len(),
        left_out: left_out.len(),
    }
}

#[cfg(test)]
#[path = "rules_tests.rs"]
mod tests;
