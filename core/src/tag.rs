//! Tags: words on questions, open questions and docs that group them.
//!
//! A tag is compared in lower case and may hold letters, digits, `_`, `-`
//! and `/`, but not only digits. `/` nests: `science/biology` is under
//! `science`, so picking `science` also finds it (see [`covers`]).

/// The most tags one question, open question or doc can carry.
pub const MAX: usize = 32;

/// The longest a tag can be, in characters: as long as a namespace name
/// could be, so every namespace became a tag.
pub const MAX_LEN: usize = 200;

/// A tag as stored and compared: lower case, without `#`, or `None` when
/// the word isn't a tag.
#[must_use]
pub fn tag(word: &str) -> Option<String> {
    let t = word.trim().trim_start_matches('#').trim_end_matches('/');
    let ok = !t.is_empty()
        && t.chars().count() <= MAX_LEN
        && t.chars().all(|c| c.is_alphanumeric() || "_-/".contains(c))
        && !t.chars().all(|c| c.is_ascii_digit())
        && t.split('/').all(|part| !part.is_empty());
    ok.then(|| t.to_lowercase())
}

/// Tags from what was typed (words split by spaces or commas, a leading
/// `#` allowed), sorted and without repeats; or the first word that isn't
/// a tag.
///
/// # Errors
///
/// The word that isn't a tag, or a note that there are too many.
pub fn set(input: &str) -> Result<Vec<String>, String> {
    let mut tags = input
        .split([' ', ',', '\n', '\t', '\r'])
        .filter(|w| !w.trim().is_empty())
        .map(|w| {
            tag(w).ok_or_else(|| {
                if w.trim().chars().count() > MAX_LEN {
                    format!("a tag can be at most {MAX_LEN} characters long")
                } else {
                    format!(
                        "“{}” isn't a tag: use letters, digits, _, - and /",
                        w.trim()
                    )
                }
            })
        })
        .collect::<Result<Vec<String>, String>>()?;
    tags.sort();
    tags.dedup();
    if tags.len() > MAX {
        return Err(format!("at most {MAX} tags"));
    }
    Ok(tags)
}

/// Whether picking `filter` finds something tagged `tag`: the same tag, or
/// one nested under it (`science` covers `science/biology`, not
/// `sciences`).
#[must_use]
pub fn covers(filter: &str, tag: &str) -> bool {
    tag.strip_prefix(filter)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::{covers, set, tag};

    #[test]
    fn tags_are_lower_case_words_that_may_nest() {
        assert_eq!(tag("#Biology").as_deref(), Some("biology"));
        assert_eq!(tag("science/biology/").as_deref(), Some("science/biology"));
        assert_eq!(tag("exam_2025-jan").as_deref(), Some("exam_2025-jan"));
        assert_eq!(tag("2024"), None);
        assert_eq!(tag("a//b"), None);
        assert_eq!(tag("/a"), None);
        assert_eq!(tag("a b"), None);
        assert_eq!(tag("  "), None);
        assert!(tag(&"a".repeat(super::MAX_LEN)).is_some());
        assert_eq!(tag(&"a".repeat(super::MAX_LEN + 1)), None);
    }

    #[test]
    fn a_set_is_sorted_without_repeats() {
        assert_eq!(set("b, a #A").unwrap(), ["a", "b"]);
        assert_eq!(
            set("Biology, #cell/parts  biology\nproteins/").unwrap(),
            ["biology", "cell/parts", "proteins"]
        );
        assert_eq!(set(" , ").unwrap(), [] as [String; 0]);
        assert!(set("ok no!").unwrap_err().contains("no!"));
        let many: Vec<String> =
            (0..=super::MAX).map(|i| format!("t{i}")).collect();
        assert!(set(&many.join(" ")).is_err());
    }

    #[test]
    fn a_tag_covers_itself_and_what_nests_under_it() {
        assert!(covers("science", "science"));
        assert!(covers("science", "science/biology"));
        assert!(!covers("science", "sciences"));
        assert!(!covers("science/biology", "science"));
    }
}
