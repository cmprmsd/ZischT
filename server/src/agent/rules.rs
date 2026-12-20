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

use crate::agent::attachments::{cut, fenced, line, rule};
use crate::drive::DriveStore;

/// The Drive format of a rule.
pub const RULE_FORMAT: &str = "JsonAIFact";
/// Most characters of rule text (names and contents) in one system message.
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

/// The "Rules from Warp Drive" section for `rules` (newest first); None when
/// there are none. Rules are kept newest first while their names and
/// contents fit in [`RULES_CHARS`]; the first one that does not fit and all
/// older ones are left out, with a line saying how many. The newest rule is
/// always kept: when it alone is larger than the limit, its content is cut
/// with a `[truncated]` marker.
pub fn section(rules: &[Rule]) -> Option<String> {
    if rules.is_empty() {
        return None;
    }
    let mut text = format!("## Rules from Warp Drive\n\n{RULES_NOTE}\n");
    let mut used = 0;
    let mut kept = 0;
    for rule in rules {
        let name = if rule.name.trim().is_empty() {
            "(unnamed)".to_owned()
        } else {
            line(rule.name.trim())
        };
        let name_chars = name.chars().count();
        let content = rule.content.trim();
        let content_chars = content.chars().count();
        let content = if used + name_chars + content_chars <= RULES_CHARS {
            content.to_owned()
        } else if kept == 0 {
            cut(content, RULES_CHARS.saturating_sub(name_chars))
        } else {
            break;
        };
        used += name_chars + content_chars.min(RULES_CHARS);
        kept += 1;
        let _ = write!(text, "\n### Rule: {name}\n\n{}\n", fenced(&content));
    }
    let left_out = rules.len() - kept;
    if left_out > 0 {
        let rules_word = if left_out == 1 {
            "rule was"
        } else {
            "rules were"
        };
        let _ = write!(
            text,
            "\n{left_out} older {rules_word} left out: the newer ones above already use the \
             {RULES_CHARS} characters allowed for rules.\n"
        );
    }
    Some(text.trim_end().to_owned())
}

#[cfg(test)]
#[path = "rules_tests.rs"]
mod tests;
