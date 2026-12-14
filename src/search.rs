//! Fuzzy matching for the command palette.
//!
//! Kept separate from the palette's drawing code so the ranking — the only
//! part with any judgement in it — can be tested without a window system.

/// Subsequence match with a bonus for prefix and word-start hits.
///
/// Deliberately simple: the corpus is a few dozen short labels, so ranking
/// quality matters far more than the algorithm being clever. "bf" should
/// find Buffer; "rr" should find Reproject raster.
pub fn score(query: &str, text: &str) -> Option<i32> {
    if query.is_empty() {
        return Some(0);
    }
    let haystack: Vec<char> = text.to_lowercase().chars().collect();
    let needle: Vec<char> = query.to_lowercase().chars().collect();
    let mut points = 0;
    let mut hay = 0;
    for (n, ch) in needle.iter().enumerate() {
        let found = haystack[hay..].iter().position(|h| h == ch)? + hay;
        // A match at the very start, or at the start of a word, is far more
        // likely to be what the user meant.
        if found == 0 {
            points += 12;
        } else if !haystack[found - 1].is_alphanumeric() {
            points += 8;
        } else if found == hay && n > 0 {
            points += 4; // contiguous run
        }
        points += 1;
        hay = found + 1;
    }
    // Shorter labels win ties, so "Buffer" beats "Terrain ruggedness".
    Some(points - (text.len() as i32 / 8))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_query_matches_everything() {
        assert_eq!(score("", "anything"), Some(0));
    }

    #[test]
    fn matches_are_subsequences_not_substrings() {
        assert!(score("bf", "Buffer").is_some());
        assert!(score("rpj", "Reproject raster").is_some());
        assert!(score("zzz", "Buffer").is_none());
    }

    #[test]
    fn prefix_matches_outrank_later_ones() {
        let prefix = score("buf", "Buffer").unwrap();
        let later = score("buf", "Rebuffer something").unwrap();
        assert!(prefix > later, "{prefix} should beat {later}");
    }

    #[test]
    fn word_starts_outrank_mid_word_hits() {
        let word_start = score("ri", "Raster index").unwrap();
        let mid = score("ri", "Terrain ruggedness index").unwrap();
        assert!(word_start > mid, "{word_start} should beat {mid}");
    }

    #[test]
    fn shorter_labels_win_ties() {
        let short = score("b", "Buffer").unwrap();
        let long = score("b", "Build overviews for a raster layer").unwrap();
        assert!(short > long);
    }

    #[test]
    fn matching_ignores_case() {
        assert_eq!(score("BUF", "buffer").is_some(), true);
        assert_eq!(score("buf", "BUFFER").is_some(), true);
    }

    #[test]
    fn every_tool_is_reachable_by_its_own_name() {
        for tool in crate::tools::TOOLS {
            let haystack = format!("{} {}", tool.name, tool.category);
            assert!(
                score(tool.name, &haystack).is_some(),
                "{} is unreachable in the palette",
                tool.name
            );
        }
    }

    #[test]
    fn a_realistic_query_ranks_the_right_tool_first() {
        let mut ranked: Vec<(i32, &str)> = crate::tools::TOOLS
            .iter()
            .filter_map(|t| {
                score("buffer", &format!("{} {}", t.name, t.category)).map(|s| (s, t.name))
            })
            .collect();
        ranked.sort_by(|a, b| b.0.cmp(&a.0));
        assert_eq!(ranked.first().map(|(_, n)| *n), Some("Buffer"));
    }
}
