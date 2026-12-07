use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CharDistanceKind {
    AdjacentColumn,
    ShiftMismatch,
}

/// US QWERTY <-> Thai Kedmanee full bidirectional character mapping & keyboard distance table.
pub struct LayoutMapper {
    en_to_th: HashMap<char, char>,
    th_to_en: HashMap<char, char>,
    distance_map: HashMap<(char, char), CharDistanceKind>,
}

/// Pairs `(en_unshifted, en_shifted, th_unshifted, th_shifted)` across all 47 printable keys on a standard Kedmanee keyboard.
/// Note: Grave accent (`~` / `` ` ``) is intentionally omitted from layout conversion as many Thai Windows setups bind it to toggle language.
const KEY_TABLE: &[(char, char, char, char)] = &[
    ('1', '!', 'ๅ', '+'),
    ('2', '@', '/', '๑'),
    ('3', '#', '-', '๒'),
    ('4', '$', 'ภ', '๓'),
    ('5', '%', 'ถ', '๔'),
    ('6', '^', 'ุ', 'ู'),
    ('7', '&', 'ึ', '฿'),
    ('8', '*', 'ค', '๕'),
    ('9', '(', 'ต', '๖'),
    ('0', ')', 'จ', '๗'),
    ('-', '_', 'ข', '๘'),
    ('=', '+', 'ช', '๙'),
    ('q', 'Q', 'ๆ', '๐'),
    ('w', 'W', 'ไ', '"'),
    ('e', 'E', 'ำ', 'ฎ'),
    ('r', 'R', 'พ', 'ฑ'),
    ('t', 'T', 'ะ', 'ธ'),
    ('y', 'Y', 'ั', 'ํ'),
    ('u', 'U', 'ี', '๊'),
    ('i', 'I', 'ร', 'ณ'),
    ('o', 'O', 'น', 'ฯ'),
    ('p', 'P', 'ย', 'ญ'),
    ('[', '{', 'บ', 'ฐ'),
    (']', '}', 'ล', ','),
    ('\\', '|', 'ฃ', 'ฅ'),
    ('a', 'A', 'ฟ', 'ฤ'),
    ('s', 'S', 'ห', 'ฆ'),
    ('d', 'D', 'ก', 'ฏ'),
    ('f', 'F', 'ด', 'โ'),
    ('g', 'G', 'เ', 'ฌ'),
    ('h', 'H', '้', '็'),
    ('j', 'J', '่', '๋'),
    ('k', 'K', 'า', 'ษ'),
    ('l', 'L', 'ส', 'ศ'),
    (';', ':', 'ว', 'ซ'),
    ('\'', '"', 'ง', '.'),
    ('z', 'Z', 'ผ', '('),
    ('x', 'X', 'ป', ')'),
    ('c', 'C', 'แ', 'ฉ'),
    ('v', 'V', 'อ', 'ฮ'),
    ('b', 'B', 'ิ', 'ฺ'),
    ('n', 'N', 'ื', '์'),
    ('m', 'M', 'ท', '?'),
    (',', '<', 'ม', 'ฒ'),
    ('.', '>', 'ใ', 'ฬ'),
    ('/', '?', 'ฝ', 'ฦ'),
];

const ADJACENT_PAIRS: &[&str] = &[
    // English QWERTY rows
    "12", "23", "34", "45", "56", "67", "78", "89", "90", "0-", "-=",
    "qw", "we", "er", "rt", "ty", "yu", "ui", "io", "op", "p[", "[]",
    "as", "sd", "df", "fg", "gh", "hj", "jk", "kl", "l;", ";'",
    "zx", "xc", "cv", "vb", "bn", "nm", "m,", ",.", "./",
    // Thai Kedmanee unshifted rows
    "ๅ/", "/-", "-ภ", "ภถ", "ถุ", "ุึ", "ึค", "คต", "ตจ", "จข", "ขช",
    "ๆไ", "ไำ", "ำพ", "พะ", "ะั", "ัี", "ีร", "รน", "นย", "ยบ", "บล",
    "ฟห", "หก", "กด", "ดเ", "เ้", "้่", "่า", "าส", "สว", "วง",
    "ผป", "ปแ", "แอ", "อิ", "ิื", "ืท", "ทม", "มใ", "ใฝ",
    // Thai Kedmanee shifted rows
    "+๑", "๑๒", "๒๓", "๓๔", "๔ู", "ู฿", "฿๕", "๕๖", "๖๗", "๗๘", "๘๙",
    "๐\"", "\"ฎ", "ฎฑ", "ฑธ", "ธํ", "ํ๊", "๊ณ", "ณฯ", "ฯญ", "ญฐ", "ฐ,",
    "ฤฆ", "ฆฏ", "ฏโ", "โฌ", "ฌ็", "็๋", "๋ษ", "ษศ", "ศซ", "ซ.",
    "()", ")ฉ", "ฉฮ", "ฮฺ", "ฺ์", "์?", "?ฒ", "ฒฬ", "ฬฦ",
];

impl Default for LayoutMapper {
    fn default() -> Self {
        Self::new()
    }
}

impl LayoutMapper {
    pub fn new() -> Self {
        let mut en_to_th = HashMap::with_capacity(128);
        let mut th_to_en = HashMap::with_capacity(128);
        let mut distance_map = HashMap::with_capacity(512);

        // Populate key mapping (insert unshifted after shifted if ambiguous so common unshifted wins on reverse lookup)
        for &(en_u, en_s, th_u, th_s) in KEY_TABLE {
            en_to_th.insert(en_s, th_s);
            en_to_th.insert(en_u, th_u);

            th_to_en.entry(th_s).or_insert(en_s);
            th_to_en.insert(th_u, en_u);

            // Shift mismatch pairs on Thai keyboard
            let th_u_l = th_u.to_lowercase().next().unwrap_or(th_u);
            let th_s_l = th_s.to_lowercase().next().unwrap_or(th_s);
            if th_u_l != th_s_l {
                distance_map.insert((th_u_l, th_s_l), CharDistanceKind::ShiftMismatch);
                distance_map.insert((th_s_l, th_u_l), CharDistanceKind::ShiftMismatch);
            }
        }

        for pair in ADJACENT_PAIRS {
            let mut chars = pair.chars();
            if let (Some(a), Some(b)) = (chars.next(), chars.next()) {
                distance_map.insert((a, b), CharDistanceKind::AdjacentColumn);
                distance_map.insert((b, a), CharDistanceKind::AdjacentColumn);
            }
        }

        Self {
            en_to_th,
            th_to_en,
            distance_map,
        }
    }

    #[inline]
    pub fn en_char_to_th(&self, c: char) -> Option<char> {
        self.en_to_th.get(&c).copied()
    }

    #[inline]
    pub fn th_char_to_en(&self, c: char) -> Option<char> {
        self.th_to_en.get(&c).copied()
    }

    /// Map a full string from English QWERTY keys to Thai Kedmanee.
    pub fn en_str_to_th(&self, s: &str) -> String {
        s.chars()
            .map(|c| self.en_to_th.get(&c).copied().unwrap_or(c))
            .collect()
    }

    /// Map a full string from Thai Kedmanee keys to English QWERTY.
    pub fn th_str_to_en(&self, s: &str) -> String {
        s.chars()
            .map(|c| self.th_to_en.get(&c).copied().unwrap_or(c))
            .collect()
    }

    /// Smart bidirectional toggle for selected text (`Shift + Caps Lock`).
    /// Converts Thai clusters to English and English clusters to Thai, handling shared punctuation contextually.
    pub fn toggle_selection_text(&self, input: &str) -> String {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum LangHint {
            Thai,
            English,
        }

        let is_thai_unicode = |c: char| ('\u{0E01}'..='\u{0E5B}').contains(&c);
        let is_ascii_letter = |c: char| c.is_ascii_alphabetic();

        // Determine dominant language as initial fallback for leading punctuation (e.g. `"`, `(`, `.`, `/`)
        let thai_count = input.chars().filter(|&c| is_thai_unicode(c)).count();
        let eng_count = input.chars().filter(|&c| is_ascii_letter(c)).count();
        let non_ws_only_thai_num_punct = thai_count == 0
            && eng_count == 0
            && input.chars().any(|c| c == '/' || c == '-')
            && input
                .chars()
                .all(|c| c.is_whitespace() || c == '/' || c == '-');
        let mut last_lang = if (thai_count >= eng_count && thai_count > 0) || non_ws_only_thai_num_punct {
            LangHint::Thai
        } else {
            LangHint::English
        };

        let mut out = String::with_capacity(input.len() * 2);
        for c in input.chars() {
            if c.is_whitespace() {
                out.push(c);
                continue;
            }
            if is_thai_unicode(c) {
                last_lang = LangHint::Thai;
                out.push(self.th_to_en.get(&c).copied().unwrap_or(c));
            } else if is_ascii_letter(c) {
                last_lang = LangHint::English;
                out.push(self.en_to_th.get(&c).copied().unwrap_or(c));
            } else {
                // Ambiguous ASCII symbol/digit: convert according to surrounding language context
                match last_lang {
                    LangHint::Thai => {
                        if let Some(mapped) = self.th_to_en.get(&c) {
                            out.push(*mapped);
                        } else if let Some(mapped) = self.en_to_th.get(&c) {
                            out.push(*mapped);
                        } else {
                            out.push(c);
                        }
                    }
                    LangHint::English => {
                        if let Some(mapped) = self.en_to_th.get(&c) {
                            out.push(*mapped);
                        } else if let Some(mapped) = self.th_to_en.get(&c) {
                            out.push(*mapped);
                        } else {
                            out.push(c);
                        }
                    }
                }
            }
        }
        out
    }

    #[inline]
    pub fn distance_kind(&self, a: char, b: char) -> Option<CharDistanceKind> {
        self.distance_map.get(&(a, b)).copied()
    }
}
