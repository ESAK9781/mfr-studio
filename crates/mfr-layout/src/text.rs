//! Deterministic text measurement and word wrapping.
//!
//! Widths come from the Adobe Times-Roman AFM metrics (units per 1000 em), which match
//! Times New Roman closely enough that preview, PDF, and DOCX line breaks agree.

/// Typographic line height as a multiple of the font size (Word "single" spacing for TNR).
pub const LINE_HEIGHT_FACTOR: f32 = 1.15;

/// Distance from the top of a line box to the text baseline, as a multiple of the font size.
pub const FONT_ASCENT_FACTOR: f32 = 0.891;

/// Times-Roman advance widths for ASCII `0x20..=0x7E`.
const TIMES_ROMAN_ASCII: [u16; 95] = [
    // space ! " # $ % & ' ( ) * + , - . /
    250, 333, 408, 500, 500, 833, 778, 333, 333, 333, 500, 564, 250, 333, 250, 278,
    // 0-9
    500, 500, 500, 500, 500, 500, 500, 500, 500, 500,
    // : ; < = > ? @
    278, 278, 564, 564, 564, 444, 921,
    // A-Z
    722, 667, 667, 722, 611, 556, 722, 722, 333, 389, 722, 611, 889, 722, 722, 556, 722, 667, 556,
    611, 722, 722, 944, 722, 722, 611,
    // [ \ ] ^ _ `
    333, 278, 333, 469, 500, 333,
    // a-z
    444, 500, 444, 500, 444, 333, 500, 500, 278, 278, 500, 278, 778, 500, 500, 500, 500, 333, 389,
    278, 500, 500, 722, 500, 500, 444,
    // { | } ~
    480, 200, 480, 541,
];

/// Times-Roman advance width of `c` in 1/1000 em.
pub fn char_width_units(c: char) -> u16 {
    match c {
        ' '..='~' => TIMES_ROMAN_ASCII[c as usize - 0x20],
        '\t' | '\u{a0}' => 250,
        '\u{2018}' | '\u{2019}' => 333,
        '\u{201c}' | '\u{201d}' => 444,
        '\u{2013}' => 500,
        '\u{2014}' => 1000,
        '\u{2022}' => 350,
        _ => 500,
    }
}

/// Width in points of `text` set in Times-Roman at `font_size_pt`.
pub fn text_width_pt(text: &str, font_size_pt: f32) -> f32 {
    let units: u32 = text.chars().map(|c| u32::from(char_width_units(c))).sum();
    units as f32 * font_size_pt / 1000.0
}

/// Approximate width of uppercase Copperplate Gothic Bold text (letterhead only).
///
/// Renderers with real Copperplate metrics should recenter using the element's `align`.
pub fn copperplate_width_estimate_pt(text: &str, font_size_pt: f32) -> f32 {
    let units: u32 = text
        .chars()
        .map(|c| if c == ' ' { 320 } else { 760 })
        .sum();
    units as f32 * font_size_pt / 1000.0
}

/// Line height in points for a given font size.
pub fn line_height_pt(font_size_pt: f32) -> f32 {
    font_size_pt * LINE_HEIGHT_FACTOR
}

const FIT_EPSILON: f32 = 0.01;

/// Greedy word wrap. The first line may be `first_width_pt` wide and every later line
/// `rest_width_pt` wide. Original inter-word spacing (e.g. two spaces after a sentence) is
/// preserved; spaces at a break are dropped. `\n` forces a hard break. Words wider than a
/// whole line are broken between characters. Always returns at least one line.
pub fn wrap_text(
    text: &str,
    first_width_pt: f32,
    rest_width_pt: f32,
    font_size_pt: f32,
) -> Vec<String> {
    let min_width = font_size_pt;
    let first = first_width_pt.max(min_width);
    let rest = rest_width_pt.max(min_width);
    let mut lines: Vec<String> = Vec::new();

    for segment in text.split('\n') {
        let mut width = if lines.is_empty() { first } else { rest };
        let mut cur = String::new();
        let mut cur_w = 0.0_f32;

        for (spaces, word) in tokens(segment) {
            let word_w = text_width_pt(word, font_size_pt);
            if !cur.is_empty() {
                let sp_w = text_width_pt(spaces, font_size_pt);
                if cur_w + sp_w + word_w <= width + FIT_EPSILON {
                    cur.push_str(spaces);
                    cur.push_str(word);
                    cur_w += sp_w + word_w;
                    continue;
                }
                lines.push(std::mem::take(&mut cur));
                width = rest;
            }
            // `cur` is empty here: place the word, breaking it if it cannot fit on a line.
            if word_w <= width + FIT_EPSILON {
                cur.push_str(word);
                cur_w = word_w;
            } else {
                cur_w = 0.0;
                for c in word.chars() {
                    let cw = text_width_pt(c.encode_utf8(&mut [0; 4]), font_size_pt);
                    if !cur.is_empty() && cur_w + cw > width + FIT_EPSILON {
                        lines.push(std::mem::take(&mut cur));
                        width = rest;
                        cur_w = 0.0;
                    }
                    cur.push(c);
                    cur_w += cw;
                }
            }
        }
        lines.push(cur);
    }
    lines
}

/// Splits a line into `(preceding_whitespace, word)` pairs; trailing whitespace is dropped.
fn tokens(s: &str) -> Vec<(&str, &str)> {
    let bytes = s.as_bytes();
    let is_ws = |b: u8| b == b' ' || b == b'\t';
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let ws_start = i;
        while i < bytes.len() && is_ws(bytes[i]) {
            i += 1;
        }
        let word_start = i;
        while i < bytes.len() && !is_ws(bytes[i]) {
            i += 1;
        }
        if word_start == i {
            break;
        }
        out.push((&s[ws_start..word_start], &s[word_start..i]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_glyph_widths() {
        assert_eq!(char_width_units(' '), 250);
        assert_eq!(char_width_units('A'), 722);
        assert_eq!(char_width_units('W'), 944);
        assert_eq!(char_width_units('a'), 444);
        assert_eq!(char_width_units('~'), 541);
        assert!((text_width_pt("MM", 12.0) - 2.0 * 889.0 * 12.0 / 1000.0).abs() < 1e-4);
    }

    #[test]
    fn wrap_respects_widths_and_preserves_double_spaces() {
        let text = "One two.  Three four five six seven eight nine ten eleven twelve.";
        let lines = wrap_text(text, 100.0, 200.0, 12.0);
        assert!(lines.len() > 1);
        assert!(text_width_pt(&lines[0], 12.0) <= 100.0 + FIT_EPSILON);
        for l in &lines[1..] {
            assert!(text_width_pt(l, 12.0) <= 200.0 + FIT_EPSILON);
            assert!(!l.starts_with(' ') && !l.ends_with(' '));
        }
        assert_eq!(lines.join(" ").replace("  ", " "), text.replace("  ", " "));
        assert!(wrap_text("One two.  Three", 500.0, 500.0, 12.0)[0].contains(".  T"));
    }

    #[test]
    fn wrap_handles_empty_hard_breaks_and_long_words() {
        assert_eq!(wrap_text("", 100.0, 100.0, 12.0), vec![String::new()]);
        assert_eq!(wrap_text("a\nb", 100.0, 100.0, 12.0), vec!["a", "b"]);
        let long = "X".repeat(60);
        let lines = wrap_text(&long, 100.0, 100.0, 12.0);
        assert!(lines.len() > 1);
        assert_eq!(lines.concat(), long);
        for l in &lines {
            assert!(text_width_pt(l, 12.0) <= 100.0 + FIT_EPSILON);
        }
    }
}
