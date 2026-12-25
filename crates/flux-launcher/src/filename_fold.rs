//! Filename folding for the Everything trailing-window certificate.
//!
//! Everything 1.4 matches plain queries case-insensitively and ignores
//! diacritics by default. To certify that the rows kept by the local window
//! filter are exactly the rows Everything would return, the window folds each
//! filename the same way before matching. The table covers Latin letters whose
//! canonical decomposition strips down to one ASCII letter; the extra arms
//! cover the letters Everything folds even though Unicode gives them no
//! canonical decomposition (verified live against Everything 1.4.1: `Ø`/`ø`
//! and `Œ`/`œ` fold to `o`, `Ł`/`ł` to `l`, `Đ`/`đ` to `d`, `Æ`/`æ` to `a`,
//! `Ħ`/`ħ` to `h`, `ı` to `i`, `Ŧ`/`ŧ` to `t`, `Ǿ`/`ǿ` to `o`). Canonical
//! runs are restricted to Latin-1 and Latin Extended-A; Extended-B/Additional
//! and Vietnamese tonal blocks are left opaque until verified on live IPC.
//! Letters Everything leaves distinct (`ß`, `Ð`, `Þ`, `Ŋ`, `ﬁ` ligature, and
//! every non-Latin script) are returned as `None`, so the caller marks the row
//! opaque and fails closed if such a row could still enter the top sixteen.

/// Sorted, non-overlapping inclusive runs of code points that fold to one
/// ASCII letter.
const LATIN_FOLD_RUNS: &[(u16, u16, u8)] = &[
    (0x00C0, 0x00C5, b'a'),
    (0x00C7, 0x00C7, b'c'),
    (0x00C8, 0x00CB, b'e'),
    (0x00CC, 0x00CF, b'i'),
    (0x00D1, 0x00D1, b'n'),
    (0x00D2, 0x00D6, b'o'),
    (0x00D9, 0x00DC, b'u'),
    (0x00DD, 0x00DD, b'y'),
    (0x00E0, 0x00E5, b'a'),
    (0x00E7, 0x00E7, b'c'),
    (0x00E8, 0x00EB, b'e'),
    (0x00EC, 0x00EF, b'i'),
    (0x00F1, 0x00F1, b'n'),
    (0x00F2, 0x00F6, b'o'),
    (0x00F9, 0x00FC, b'u'),
    (0x00FD, 0x00FD, b'y'),
    (0x00FF, 0x00FF, b'y'),
    (0x0100, 0x0105, b'a'),
    (0x0106, 0x010D, b'c'),
    (0x010E, 0x010F, b'd'),
    (0x0112, 0x011B, b'e'),
    (0x011C, 0x0123, b'g'),
    (0x0124, 0x0125, b'h'),
    (0x0128, 0x0130, b'i'),
    (0x0134, 0x0135, b'j'),
    (0x0136, 0x0137, b'k'),
    (0x0139, 0x013E, b'l'),
    (0x0143, 0x0148, b'n'),
    (0x014C, 0x0151, b'o'),
    (0x0154, 0x0159, b'r'),
    (0x015A, 0x0161, b's'),
    (0x0162, 0x0165, b't'),
    (0x0168, 0x0173, b'u'),
    (0x0174, 0x0175, b'w'),
    (0x0176, 0x0178, b'y'),
    (0x0179, 0x017E, b'z'),
];

/// Fold one non-ASCII character to its ASCII letter when Everything's default
/// matching treats it as that letter.
fn fold_latin(character: char) -> Option<u8> {
    match character {
        'Ø' | 'ø' | 'Œ' | 'œ' | 'Ǿ' | 'ǿ' => return Some(b'o'),
        'Ł' | 'ł' => return Some(b'l'),
        'Đ' | 'đ' => return Some(b'd'),
        'Æ' | 'æ' => return Some(b'a'),
        'Ħ' | 'ħ' => return Some(b'h'),
        'ı' => return Some(b'i'),
        'Ŧ' | 'ŧ' => return Some(b't'),
        _ => {}
    }
    let code = character as u32;
    if code > u16::MAX as u32 {
        return None;
    }
    let code = code as u16;
    let index = LATIN_FOLD_RUNS.partition_point(|(start, _, _)| *start <= code);
    let (start, end, folded) = LATIN_FOLD_RUNS.get(index.checked_sub(1)?)?;
    (*start <= code && code <= *end).then_some(*folded)
}

/// Fold a filename to the lowercase form used for local substring matching.
///
/// Returns the folded text and whether the name contains a character whose
/// Everything folding is not modelled here. Opaque characters emit a non-ASCII
/// sentinel (`U+FFFD`), never their lowercase mapping (Kelvin sign `K` lowercases
/// to ASCII `k` and must not synthesize a match Everything did not make). Thus a
/// substring match for a plain ASCII query can only span verified ASCII/folded
/// characters. An opaque row that does not match locally still might match under
/// Everything, so the window refuses to certify a query while such a row could
/// still reach the top sixteen.
pub(crate) fn fold_filename(title: &str) -> (String, bool) {
    let mut folded = String::with_capacity(title.len());
    let mut opaque = false;
    for character in title.chars() {
        if character.is_ascii() {
            folded.push(character.to_ascii_lowercase());
        } else if let Some(letter) = fold_latin(character) {
            folded.push(char::from(letter));
        } else {
            opaque = true;
            folded.push('\u{FFFD}');
        }
    }
    (folded, opaque)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_latin_diacritics_like_everything() {
        assert_eq!(
            fold_filename("Pokémon.lnk"),
            (String::from("pokemon.lnk"), false)
        );
        assert_eq!(fold_filename("café.txt"), (String::from("cafe.txt"), false));
        assert_eq!(
            fold_filename("Ångström.txt"),
            (String::from("angstrom.txt"), false)
        );
        assert_eq!(
            fold_filename("İstanbul.txt"),
            (String::from("istanbul.txt"), false)
        );
        assert_eq!(
            fold_filename("Øresund.txt"),
            (String::from("oresund.txt"), false)
        );
        assert_eq!(fold_filename("Łódź.txt"), (String::from("lodz.txt"), false));
        assert_eq!(
            fold_filename("Æther.txt"),
            (String::from("ather.txt"), false)
        );
        assert_eq!(fold_filename("Œuf.txt"), (String::from("ouf.txt"), false));
        assert_eq!(
            fold_filename("Müller.txt"),
            (String::from("muller.txt"), false)
        );
    }

    #[test]
    fn leaves_unfolded_letters_opaque() {
        for title in [
            "Straße.txt",
            "Ðelta.txt",
            "Þorn.txt",
            "Ŋame.txt",
            "фото.txt",
            "ﬁle.txt",
        ] {
            let (folded, opaque) = fold_filename(title);
            assert!(opaque, "{title} must stay opaque");
            assert!(!folded.is_ascii(), "{title} keeps a non-ASCII sentinel");
        }
    }

    #[test]
    fn opaque_characters_cannot_contribute_ascii_lowercase_matches() {
        // Kelvin sign U+212A would lowercase to ASCII 'k'; it and other unmodelled
        // symbols must leave only non-ASCII sentinels in their place.
        for title in ["Kelvin.txt", "Ken_ke.txt", "İtest.txt"] {
            let (folded, _) = fold_filename(title);
            for ch in folded.chars() {
                assert!(
                    ch.is_ascii() || ch == '\u{FFFD}',
                    "{title} emitted unexpected {ch:?} in folded text"
                );
            }
        }
        let (kelvin_ke, opaque) = fold_filename("Ken_ke.txt");
        assert!(opaque);
        assert!(!kelvin_ke.contains("ken"), "K must not fold to k");
        // Combining marks are opaque rather than silently stripped.
        assert!(fold_filename("e\u{301}.txt").1);
        // Narrowed runs: Vietnamese / Extended-B blocks stay opaque.
        assert!(fold_filename("ắ.txt").1);
        assert!(fold_filename("Ơ.txt").1);
        assert!(!fold_filename("café.txt").1);
        assert!(!fold_filename("Ő.txt").1);
    }

    #[test]
    fn fold_runs_are_sorted_disjoint_and_clear_of_explicit_arms() {
        for pair in LATIN_FOLD_RUNS.windows(2) {
            assert!(pair[0].1 < pair[1].0, "runs overlap or unsorted: {pair:?}");
        }
        for &(start, end, _) in LATIN_FOLD_RUNS {
            assert!(start <= end && end <= 0x017E);
            for c in [
                'Ø', 'ø', 'Œ', 'œ', 'Ǿ', 'ǿ', 'Ł', 'ł', 'Đ', 'đ', 'Æ', 'æ', 'Ħ', 'ħ', 'ı', 'Ŧ', 'ŧ',
            ] {
                let code = c as u16;
                assert!(
                    !(start <= code && code <= end),
                    "{c} covered by range {start:x}-{end:x}"
                );
            }
        }
    }
}
