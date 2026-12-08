//! The v2 word rule: a paraphrase may not reuse a meaningful word of the title
//! or aliases of the record it expects. The rule is frozen so earlier v2 runs
//! stay comparable.

use crate::eval::Lang;

const EN: &[&str] = &[
    "a", "an", "the", "and", "or", "but", "of", "to", "in", "on", "at", "by", "for", "from",
    "with", "without", "about", "into", "over", "under", "after", "before", "during", "between",
    "is", "are", "was", "were", "be", "been", "being", "am", "do", "does", "did", "have", "has",
    "had", "can", "could", "should", "would", "will", "may", "might", "must", "shall", "i", "me",
    "my", "we", "us", "our", "you", "your", "it", "its", "they", "them", "their", "he", "him",
    "his", "she", "her", "this", "that", "these", "those", "there", "here", "what", "which", "who",
    "whom", "whose", "when", "where", "why", "how", "if", "then", "than", "so", "not", "no", "any",
    "some", "all", "each", "every", "other", "as", "also", "just", "only", "too", "very",
];

const ID: &[&str] = &[
    "yang",
    "dan",
    "atau",
    "tetapi",
    "tapi",
    "di",
    "ke",
    "dari",
    "untuk",
    "dengan",
    "pada",
    "dalam",
    "oleh",
    "sebagai",
    "tentang",
    "adalah",
    "ialah",
    "ini",
    "itu",
    "apa",
    "apakah",
    "siapa",
    "kapan",
    "mana",
    "manakah",
    "bagaimana",
    "berapa",
    "mengapa",
    "kenapa",
    "saya",
    "aku",
    "kami",
    "kita",
    "kamu",
    "anda",
    "dia",
    "mereka",
    "ada",
    "tidak",
    "bukan",
    "akan",
    "sudah",
    "belum",
    "sedang",
    "bisa",
    "dapat",
    "harus",
    "boleh",
    "juga",
    "saja",
    "hanya",
    "lagi",
    "setiap",
    "semua",
    "para",
    "pun",
    "agar",
    "supaya",
    "jika",
    "kalau",
    "karena",
    "saat",
    "ketika",
];

const ES: &[&str] = &[
    "el", "la", "los", "las", "un", "una", "unos", "unas", "lo", "al", "del", "de", "a", "en", "y",
    "e", "o", "u", "que", "qué", "quién", "quiénes", "cuál", "cuáles", "cuándo", "cuánto",
    "cuánta", "cuántos", "cuántas", "cómo", "dónde", "por", "para", "con", "sin", "sobre", "entre",
    "hasta", "desde", "es", "son", "está", "están", "ser", "estar", "hay", "se", "su", "sus", "mi",
    "mis", "tu", "tus", "nuestro", "nuestra", "nuestros", "nuestras", "yo", "nosotros", "usted",
    "ustedes", "ellos", "ellas", "este", "esta", "estos", "estas", "ese", "esa", "eso", "esto",
    "no", "sí", "si", "más", "muy", "también", "cada", "todo", "todos", "toda", "todas",
];

const DE: &[&str] = &[
    "der", "die", "das", "den", "dem", "des", "ein", "eine", "einen", "einem", "einer", "eines",
    "und", "oder", "aber", "zu", "zum", "zur", "im", "in", "am", "an", "auf", "aus", "bei", "für",
    "mit", "nach", "von", "vom", "vor", "über", "unter", "um", "durch", "gegen", "ohne", "ist",
    "sind", "war", "waren", "wird", "werden", "wurde", "hat", "haben", "kann", "können", "muss",
    "müssen", "soll", "sollen", "darf", "ich", "wir", "uns", "unser", "unsere", "unseren", "du",
    "sie", "er", "es", "man", "wie", "wann", "wo", "was", "wer", "wen", "wem", "welche", "welcher",
    "welches", "warum", "wieso", "viele", "viel", "nicht", "kein", "keine", "auch", "nur", "noch",
    "schon", "jede", "jeder", "jedes", "alle", "ob", "dass",
];

/// Unicode lowercase, split on every non-letter/digit, accents kept.
pub(crate) fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|character: char| !character.is_alphanumeric())
        .filter(|piece| !piece.is_empty())
        .map(str::to_string)
        .collect()
}

pub(crate) fn stop_words(lang: Lang) -> &'static [&'static str] {
    match lang {
        Lang::En => EN,
        Lang::Id => ID,
        Lang::Es => ES,
        Lang::De => DE,
    }
}

/// The meaningful words of the question that also appear in the title or an
/// alias, sorted and unique. Stop words of the question's own language are
/// ignored: a German "die" must not hide the English word "die".
pub(crate) fn reused_words(
    question: &str,
    lang: Lang,
    title: &str,
    aliases: &[String],
) -> Vec<String> {
    let mut title_words: std::collections::BTreeSet<String> = words(title).into_iter().collect();
    for alias in aliases {
        title_words.extend(words(alias));
    }
    let stop = stop_words(lang);

    words(question)
        .into_iter()
        .filter(|word| title_words.contains(word) && !stop.contains(&word.as_str()))
        .collect::<std::collections::BTreeSet<String>>()
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_lowercase_and_split_on_non_letters() {
        assert_eq!(
            words("Deploy-Day, deploy! v2/8080"),
            ["deploy", "day", "deploy", "v2", "8080"]
        );
    }

    #[test]
    fn words_keep_accents() {
        assert_eq!(words("¿Qué DÍA?"), ["qué", "día"]);
        assert_eq!(words("Größe über"), ["größe", "über"]);
        assert!(reused_words("dia", Lang::Es, "Día", &[]).is_empty());
    }

    #[test]
    fn stop_words_of_the_question_language_are_ignored() {
        assert_eq!(
            reused_words("what is the deploy day", Lang::En, "The deploy", &[]),
            ["deploy"]
        );
        assert_eq!(
            reused_words("kapan rilis di prod", Lang::Id, "Rilis di prod", &[]),
            ["prod", "rilis"]
        );
    }

    #[test]
    fn aliases_count_like_the_title() {
        assert_eq!(
            reused_words(
                "when is the freeze",
                Lang::En,
                "Holiday window",
                &["deploy freeze".to_string()]
            ),
            ["freeze"]
        );
    }

    #[test]
    fn stop_word_lists_are_frozen() {
        assert_eq!(stop_words(Lang::En).len(), 98);
        assert_eq!(stop_words(Lang::Id).len(), 63);
        assert_eq!(stop_words(Lang::Es).len(), 82);
        assert_eq!(stop_words(Lang::De).len(), 91);
        for lang in [Lang::En, Lang::Id, Lang::Es, Lang::De] {
            for entry in stop_words(lang) {
                assert_eq!(
                    words(entry),
                    [*entry],
                    "stop word {entry:?} is not one word"
                );
            }
        }
    }
}
