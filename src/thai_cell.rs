use crate::config::SequenceRule;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThaiCharClass {
    Consonant,
    LeadingVowel,
    AboveVowel,
    BelowVowel,
    FollowingVowel,
    ToneMark,
    Special,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ThaiCell {
    pub consonant: bool,
    pub leading_vowel: bool,
    pub above_vowel: bool,
    pub below_vowel: bool,
    pub following_vowel: bool,
    pub tone_mark: bool,
    pub special: bool,
    pub special_compatible: bool,
}

impl ThaiCell {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn replace_vowel(&mut self, vowel: ThaiCharClass) {
        self.leading_vowel = false;
        self.above_vowel = false;
        self.below_vowel = false;
        self.following_vowel = false;
        self.special = false;
        self.special_compatible = false;
        match vowel {
            ThaiCharClass::AboveVowel => self.above_vowel = true,
            ThaiCharClass::BelowVowel => self.below_vowel = true,
            ThaiCharClass::FollowingVowel => self.following_vowel = true,
            _ => {}
        }
    }
}

#[inline]
pub fn classify_thai_char(c: char) -> ThaiCharClass {
    if ('เ'..='ไ').contains(&c) {
        return ThaiCharClass::LeadingVowel;
    }
    match c {
        '\u{0E31}' | '\u{0E34}' | '\u{0E35}' | '\u{0E36}' | '\u{0E37}' | '\u{0E47}' | '\u{0E4D}' => {
            ThaiCharClass::AboveVowel
        }
        '\u{0E38}' | '\u{0E39}' | '\u{0E3A}' => ThaiCharClass::BelowVowel,
        'ะ' | 'า' | 'ๅ' => ThaiCharClass::FollowingVowel,
        '\u{0E48}' | '\u{0E49}' | '\u{0E4A}' | '\u{0E4B}' => ThaiCharClass::ToneMark,
        _ if ('ก'..='ฮ').contains(&c) => ThaiCharClass::Consonant,
        _ => ThaiCharClass::Special,
    }
}

#[inline]
pub fn is_thai_vowel(c: char) -> bool {
    ('ฯ'..='\u{0E39}').contains(&c)
        || ('เ'..='ๅ').contains(&c)
        || c == '\u{0E47}'
        || c == '\u{0E4D}'
}

#[inline]
pub fn is_thai_tone_mark(c: char) -> bool {
    ('\u{0E48}'..='\u{0E4C}').contains(&c)
}

/// Simulates Windows 10/11 WTT 2.0 Thai character cell sequence checking for a target application.
/// Returns the delta in actual characters displayed on screen (`1`, `0`, or `-1`).
pub fn merge_thai_cell(
    _last: char,
    current: char,
    rule: SequenceRule,
    cell: &mut ThaiCell,
) -> i32 {
    if !('ก'..='\u{0E4D}').contains(&current) {
        cell.reset();
        return 1;
    }

    match rule {
        SequenceRule::None => 1,
        SequenceRule::Block => {
            // Modern Windows (NT >= 6.0 / Windows 10 & 11) WTT 2.0 Basic Block behavior
            let cls = classify_thai_char(current);
            if cls == ThaiCharClass::Consonant || current == 'ฯ' {
                cell.reset();
                cell.consonant = true;
                1
            } else if cls == ThaiCharClass::LeadingVowel {
                cell.reset();
                cell.leading_vowel = true;
                1
            } else if cls == ThaiCharClass::FollowingVowel || current == 'ๆ' {
                cell.reset();
                cell.following_vowel = true;
                1
            } else if cls == ThaiCharClass::AboveVowel && current != 'ำ' {
                if (cell.consonant || _last == ' ') && !cell.above_vowel {
                    cell.above_vowel = true;
                    1
                } else {
                    0
                }
            } else if cls == ThaiCharClass::BelowVowel {
                if cell.consonant || cell.leading_vowel || cell.following_vowel {
                    1
                } else {
                    0
                }
            } else if cls == ThaiCharClass::ToneMark || current == '\u{0E4C}' {
                if cell.consonant {
                    1
                } else {
                    0
                }
            } else if current == 'ำ' {
                if cell.consonant && !cell.above_vowel {
                    cell.reset();
                    cell.following_vowel = true;
                    1
                } else {
                    0
                }
            } else {
                cell.reset();
                1
            }
        }
        SequenceRule::Replace => {
            // Microsoft Office (Word / Excel / PowerPoint / Publisher) Type & Replace behavior
            let mut cls = classify_thai_char(current);
            if current == 'ำ' {
                cls = ThaiCharClass::FollowingVowel;
            }
            match cls {
                ThaiCharClass::Consonant => {
                    if cell.consonant {
                        cell.reset();
                    }
                    cell.consonant = true;
                    1
                }
                ThaiCharClass::LeadingVowel => {
                    if cell.consonant || !cell.leading_vowel {
                        cell.reset();
                        cell.leading_vowel = true;
                        1
                    } else {
                        0
                    }
                }
                ThaiCharClass::AboveVowel
                | ThaiCharClass::BelowVowel
                | ThaiCharClass::FollowingVowel
                    if current != '\u{0E4D}' =>
                {
                    let mut delta = 0;
                    if cell.consonant {
                        if !cell.leading_vowel
                            && !cell.above_vowel
                            && !cell.below_vowel
                            && !cell.following_vowel
                            && !cell.special
                        {
                            delta = 1;
                        } else if cell.special
                            && _last == '\u{0E4C}'
                            && (current == '\u{0E34}' || current == '\u{0E38}')
                        {
                            delta = 1;
                        }
                        cell.replace_vowel(cls);
                        if current == '\u{0E34}' || current == '\u{0E38}' {
                            cell.special_compatible = true;
                        }
                    }
                    delta
                }
                ThaiCharClass::ToneMark => {
                    if cell.consonant && !cell.tone_mark && !cell.special {
                        cell.tone_mark = true;
                        1
                    } else {
                        0
                    }
                }
                _ => match current {
                    '\u{0E4C}' => {
                        let mut delta = 0;
                        if cell.consonant {
                            if !cell.above_vowel
                                && !cell.below_vowel
                                && !cell.following_vowel
                                && !cell.tone_mark
                                && !cell.special
                            {
                                delta = 1;
                            } else if !cell.tone_mark && cell.special_compatible {
                                delta = 1;
                            } else if cell.tone_mark
                                && (cell.above_vowel || cell.below_vowel || cell.following_vowel)
                                && !cell.special_compatible
                            {
                                cell.above_vowel = false;
                                cell.below_vowel = false;
                                cell.following_vowel = false;
                                cell.tone_mark = false;
                                delta = -1;
                            }
                            cell.special = true;
                        }
                        delta
                    }
                    '\u{0E4D}' => {
                        let mut delta = 0;
                        if cell.consonant {
                            if !cell.above_vowel
                                && !cell.below_vowel
                                && !cell.following_vowel
                                && !cell.tone_mark
                                && !cell.special
                            {
                                delta = 1;
                            } else if cell.tone_mark
                                && (cell.above_vowel || cell.below_vowel || cell.following_vowel)
                            {
                                cell.above_vowel = false;
                                cell.below_vowel = false;
                                cell.following_vowel = false;
                                cell.tone_mark = false;
                                delta = -1;
                            }
                            cell.special = true;
                        }
                        delta
                    }
                    'ฯ' | 'ๆ' => {
                        if cell.consonant || !cell.leading_vowel {
                            cell.reset();
                            1
                        } else {
                            0
                        }
                    }
                    _ => {
                        cell.reset();
                        1
                    }
                },
            }
        }
    }
}
