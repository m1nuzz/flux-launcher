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
//! `Ħ`/`ħ` to `h`, `ı` to `i`, `Ŧ`/`ŧ` to `t`, `Ǿ`/`ǿ` to `o`). Letters
//! Everything leaves distinct (`ß`, `Ð`, `Þ`, `Ŋ`, ligatures, and every
//! non-Latin script) are returned as `None`, so the caller marks the row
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
    (0x01A0, 0x01A1, b'o'),
    (0x01AF, 0x01B0, b'u'),
    (0x01CD, 0x01CE, b'a'),
    (0x01CF, 0x01D0, b'i'),
    (0x01D1, 0x01D2, b'o'),
    (0x01D3, 0x01DC, b'u'),
    (0x01DE, 0x01E1, b'a'),
    (0x01E6, 0x01E7, b'g'),
    (0x01E8, 0x01E9, b'k'),
    (0x01EA, 0x01ED, b'o'),
    (0x01F0, 0x01F0, b'j'),
    (0x01F4, 0x01F5, b'g'),
    (0x01F8, 0x01F9, b'n'),
    (0x01FA, 0x01FB, b'a'),
    (0x0200, 0x0203, b'a'),
    (0x0204, 0x0207, b'e'),
    (0x0208, 0x020B, b'i'),
    (0x020C, 0x020F, b'o'),
    (0x0210, 0x0213, b'r'),
    (0x0214, 0x0217, b'u'),
    (0x0218, 0x0219, b's'),
    (0x021A, 0x021B, b't'),
    (0x021E, 0x021F, b'h'),
    (0x0226, 0x0227, b'a'),
    (0x0228, 0x0229, b'e'),
    (0x022A, 0x0231, b'o'),
    (0x0232, 0x0233, b'y'),
    (0x1E00, 0x1E01, b'a'),
    (0x1E02, 0x1E07, b'b'),
    (0x1E08, 0x1E09, b'c'),
    (0x1E0A, 0x1E13, b'd'),
    (0x1E14, 0x1E1D, b'e'),
    (0x1E1E, 0x1E1F, b'f'),
    (0x1E20, 0x1E21, b'g'),
    (0x1E22, 0x1E2B, b'h'),
    (0x1E2C, 0x1E2F, b'i'),
    (0x1E30, 0x1E35, b'k'),
    (0x1E36, 0x1E3D, b'l'),
    (0x1E3E, 0x1E43, b'm'),
    (0x1E44, 0x1E4B, b'n'),
    (0x1E4C, 0x1E53, b'o'),
    (0x1E54, 0x1E57, b'p'),
    (0x1E58, 0x1E5F, b'r'),
    (0x1E60, 0x1E69, b's'),
    (0x1E6A, 0x1E71, b't'),
    (0x1E72, 0x1E7B, b'u'),
    (0x1E7C, 0x1E7F, b'v'),
    (0x1E80, 0x1E89, b'w'),
    (0x1E8A, 0x1E8D, b'x'),
    (0x1E8E, 0x1E8F, b'y'),
    (0x1E90, 0x1E95, b'z'),
    (0x1E96, 0x1E96, b'h'),
    (0x1E97, 0x1E97, b't'),
    (0x1E98, 0x1E98, b'w'),
    (0x1E99, 0x1E99, b'y'),
    (0x1EA0, 0x1EB7, b'a'),
    (0x1EB8, 0x1EC7, b'e'),
    (0x1EC8, 0x1ECB, b'i'),
    (0x1ECC, 0x1EE3, b'o'),
    (0x1EE4, 0x1EF1, b'u'),
    (0x1EF2, 0x1EF9, b'y'),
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
/// Everything folding is not modelled here. A definite ASCII substring match in
/// the folded text is always sound; an opaque row that does not match locally
/// still might match under Everything, so the window refuses to certify a query
/// while such a row could still reach the top sixteen.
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
            folded.extend(character.to_lowercase());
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
            assert!(!folded.is_ascii(), "{title} keeps its letter");
        }
    }
}
