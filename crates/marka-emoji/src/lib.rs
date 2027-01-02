//! Emoji with English and Spanish names, and a search over both.

use std::sync::LazyLock;

#[derive(Debug, PartialEq, Eq)]
pub struct Emoji {
    pub text: &'static str,
    pub name_en: &'static str,
    pub name_es: &'static str,
}

struct Entry {
    emoji: Emoji,
    /// Folded names, English then Spanish.
    names: [String; 2],
    /// Folded keywords of both languages.
    keywords: String,
}

/// Parsed on the first search, so starting the shell does not pay for it.
static ENTRIES: LazyLock<Vec<Entry>> = LazyLock::new(|| {
    include_str!("../data/emoji.tsv")
        .lines()
        .filter_map(parse)
        .collect()
});

fn parse(line: &'static str) -> Option<Entry> {
    let (names, keywords) = line
        .match_indices('\t')
        .nth(2)
        .map(|(i, _)| line.split_at(i))?;
    let mut names = names.split('\t');
    let emoji = Emoji {
        text: names.next()?,
        name_en: names.next()?,
        name_es: names.next()?,
    };
    Some(Entry {
        names: [fold(emoji.name_en), fold(emoji.name_es)],
        keywords: fold(keywords),
        emoji,
    })
}

/// At most `limit` emoji where every word of `query` starts a word of the names or keywords, in
/// either language. Exact names come first, then matches on the names, then on the keywords.
pub fn search(query: &str, limit: usize) -> Vec<&'static Emoji> {
    let query = fold(query);
    let words: Vec<&str> = query.split_whitespace().collect();
    if words.is_empty() {
        return ENTRIES.iter().take(limit).map(|e| &e.emoji).collect();
    }
    let query = words.join(" ");
    let mut found: Vec<_> = ENTRIES
        .iter()
        .filter_map(|e| Some((rank(e, &query, &words)?, &e.emoji)))
        .collect();
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().take(limit).map(|(_, e)| e).collect()
}

/// Lower is better; `None` when a word is missing.
fn rank(entry: &Entry, query: &str, words: &[&str]) -> Option<u8> {
    let in_names = |word: &str| entry.names.iter().any(|name| starts_a_word(name, word));
    if entry.names.iter().any(|name| name == query) {
        Some(0)
    } else if words.iter().all(|word| in_names(word)) {
        Some(1)
    } else {
        words
            .iter()
            .all(|word| in_names(word) || starts_a_word(&entry.keywords, word))
            .then_some(2)
    }
}

fn starts_a_word(text: &str, word: &str) -> bool {
    text.match_indices(word)
        .any(|(i, _)| !text[..i].ends_with(char::is_alphanumeric))
}

/// Lowercase without accents, for the letters that English and Spanish names use.
fn fold(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .filter(|c| !('\u{300}'..='\u{36F}').contains(c))
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' | 'å' | 'ā' => 'a',
            'ç' => 'c',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' | 'ǐ' => 'i',
            'ñ' => 'n',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' | 'ō' => 'o',
            'ú' | 'ù' | 'û' | 'ü' | 'ū' => 'u',
            '’' => '\'',
            c => c,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    fn found(query: &str) -> Vec<&'static str> {
        search(query, usize::MAX).iter().map(|e| e.text).collect()
    }

    fn position(query: &str, emoji: &str) -> usize {
        found(query)
            .iter()
            .position(|e| *e == emoji)
            .unwrap_or_else(|| panic!("{query:?} does not find {emoji}"))
    }

    #[test]
    fn data_is_complete() {
        let all = search("", usize::MAX);
        assert!(all.len() >= 1900, "{}", all.len());
        for e in &all {
            assert!(!e.name_en.is_empty() && !e.name_es.is_empty(), "{e:?}");
        }
        let unique: HashSet<_> = all.iter().map(|e| e.text).collect();
        assert_eq!(unique.len(), all.len());
    }

    #[test]
    fn search_finds_both_languages() {
        for query in [
            "red heart",
            "corazón rojo",
            "corazon rojo",
            " CORAZÓN  Rojo ",
            "corazo\u{301}n rojo",
        ] {
            assert_eq!(found(query).first(), Some(&"❤️"), "{query:?}");
        }
    }

    #[test]
    fn exact_name_comes_first() {
        assert_eq!(found("fire")[0], "🔥");
        assert!(position("fire", "❤️‍🔥") > 0);
    }

    #[test]
    fn name_matches_come_before_keyword_matches() {
        let heart = search("heart", usize::MAX);
        let in_name = |e: &&Emoji| {
            e.name_en
                .split(|c: char| !c.is_alphanumeric())
                .any(|w| w.starts_with("heart"))
        };
        let names = heart.iter().take_while(|e| in_name(e)).count();
        assert!(names > 0 && names < heart.len());
        assert!(!heart[names..].iter().any(in_name));
    }

    #[test]
    fn words_match_only_at_their_start() {
        assert!(found("ainbow").is_empty());
        assert!(found("shirt").contains(&"👕"));
        assert!(found("t-sh").contains(&"👕"));
        assert!(found("#").contains(&"#️⃣"));
        assert!(found("heart zzz").is_empty());
    }

    #[test]
    fn empty_query_lists_the_first() {
        let first: Vec<_> = search(" ", 3).iter().map(|e| e.text).collect();
        assert_eq!(first, ["😀", "😃", "😄"]);
        assert_eq!(search("heart", 2).len(), 2);
    }

    #[test]
    fn every_letter_in_the_names_folds_to_ascii() {
        for e in search("", usize::MAX) {
            for name in [e.name_en, e.name_es] {
                let fold = fold(name);
                assert!(
                    !fold.contains(|c: char| c.is_alphabetic() && !c.is_ascii()),
                    "{fold}"
                );
            }
        }
    }
}
