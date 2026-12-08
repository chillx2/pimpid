use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::config::{AppConfig, OperatingMode, SequenceRule};
use crate::layout::LayoutMapper;
use crate::thai_cell::{is_thai_tone_mark, is_thai_vowel, merge_thai_cell, ThaiCell};
use crate::trie_filter::WordFilter;

const EMBEDDED_THAI_DICT: &str = include_str!("../dict/thai.txt");
const EMBEDDED_ENG_DICT: &str = include_str!("../dict/eng.txt");
const EMBEDDED_INSTANT_EN: &str = include_str!("../dict/instant_en.txt");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    English,
    Thai,
}

impl Lang {
    #[inline]
    pub fn opposite(self) -> Self {
        match self {
            Lang::English => Lang::Thai,
            Lang::Thai => Lang::English,
        }
    }

    #[inline]
    pub fn badge(self) -> &'static str {
        match self {
            Lang::English => "EN",
            Lang::Thai => "TH",
        }
    }
}

#[derive(Debug, Clone)]
pub struct RecordedKey {
    pub en_char: char,
    pub th_char: char,
    pub is_top_row_digit: bool,
}

#[derive(Debug, Clone)]
pub struct CorrectionAction {
    pub target_lang: Lang,
    pub backspaces: usize,
    pub replacement_text: String,
    pub original_text: String,
    pub is_manual: bool,
    pub is_undo: bool,
}

#[derive(Debug, Clone)]
struct LastAutoUndo {
    original_lang: Lang,
    original_text: String,
    applied_text: String,
    applied_screen_chars: usize,
}

pub struct TypingEngine {
    pub config: AppConfig,
    pub mapper: LayoutMapper,
    pub eng_filter: WordFilter,
    pub thai_filter: WordFilter,
    pub instant_en: HashSet<String>,
    pub instant_th: HashSet<String>,
    pub ignored_words: HashSet<String>,

    base_dir: PathBuf,
    keys: Vec<RecordedKey>,
    begin_lang: Lang,
    detected_lang: Lang,
    active_rule: SequenceRule,

    // Thai WTT 2.0 screen tracking
    current_cell: ThaiCell,
    before_buffer_thai: char,
    last_thai_char: char,
    pre_switch_thai_state: (char, ThaiCell),
    thai_screen_count: i32,
    thai_vowels: usize,
    thai_tone_marks: usize,
    eng_top_digits: usize,

    // Word lifecycle flags
    manual_only: bool,
    editing: bool,
    whitespace_seen: bool,
    learn_this_en: bool,
    learnable: bool,

    // Immediate undo state if user presses Shift+Backspace right after an auto-switch
    last_auto_undo: Option<LastAutoUndo>,
}

impl TypingEngine {
    pub fn new(base_dir: &Path, config: AppConfig) -> Self {
        let mapper = LayoutMapper::new();
        let mut eng_filter = WordFilter::new(3, 3);
        let mut thai_filter = WordFilter::new(3, 3);
        let mut instant_en = HashSet::new();
        let mut instant_th = HashSet::new();

        let dict_dir = base_dir.join("dict");
        let _ = fs::create_dir_all(&dict_dir);

        // Load main dictionaries (prefer external `dict/*.txt` so user can edit freely; fallback to embedded)
        let thai_path = dict_dir.join("thai.txt");
        if let Ok(content) = fs::read_to_string(&thai_path) {
            thai_filter.load_words_from_str(&content);
        } else {
            thai_filter.load_words_from_str(EMBEDDED_THAI_DICT);
        }

        let eng_path = dict_dir.join("eng.txt");
        if let Ok(content) = fs::read_to_string(&eng_path) {
            eng_filter.load_words_from_str(&content);
        } else {
            eng_filter.load_words_from_str(EMBEDDED_ENG_DICT);
        }

        // Load user custom dictionaries (`user_th.txt`, `user_en.txt`)
        for (fname, filter) in [
            ("user_th.txt", &mut thai_filter),
            ("user_en.txt", &mut eng_filter),
        ] {
            let p = dict_dir.join(fname);
            if !p.exists() {
                let _ = fs::write(&p, "");
            } else if let Ok(content) = fs::read_to_string(&p) {
                filter.load_words_from_str(&content);
            }
        }

        // Load instant correction lists (`instant_en.txt`, `instant_th.txt`).
        // Always include embedded built-in prefixes (e.g. `jtth`, `spxth`) so upgraded installs get new rules automatically.
        for line in EMBEDDED_INSTANT_EN.lines() {
            let w = line.trim();
            if !w.is_empty() && !w.starts_with('#') {
                instant_en.insert(w.to_string());
            }
        }
        let inst_en_path = dict_dir.join("instant_en.txt");
        if let Ok(c) = fs::read_to_string(&inst_en_path) {
            for line in c.lines() {
                let w = line.trim();
                if !w.is_empty() && !w.starts_with('#') {
                    instant_en.insert(w.to_string());
                }
            }
        } else {
            let _ = fs::write(&inst_en_path, EMBEDDED_INSTANT_EN);
        }

        let inst_th_path = dict_dir.join("instant_th.txt");
        if !inst_th_path.exists() {
            let _ = fs::write(&inst_th_path, "");
        } else if let Ok(c) = fs::read_to_string(&inst_th_path) {
            for line in c.lines() {
                let w = line.trim();
                if !w.is_empty() && !w.starts_with('#') {
                    instant_th.insert(w.to_string());
                }
            }
        }

        Self {
            active_rule: config.app_rules.default_sequence_rule,
            config,
            mapper,
            eng_filter,
            thai_filter,
            instant_en,
            instant_th,
            ignored_words: HashSet::new(),
            base_dir: base_dir.to_path_buf(),
            keys: Vec::with_capacity(32),
            begin_lang: Lang::English,
            detected_lang: Lang::English,
            current_cell: ThaiCell::default(),
            before_buffer_thai: '\0',
            last_thai_char: '\0',
            pre_switch_thai_state: ('\0', ThaiCell::default()),
            thai_screen_count: 0,
            thai_vowels: 0,
            thai_tone_marks: 0,
            eng_top_digits: 0,
            manual_only: false,
            editing: false,
            whitespace_seen: false,
            learn_this_en: false,
            learnable: true,
            last_auto_undo: None,
        }
    }

    pub fn reload_config(&mut self) {
        self.config = AppConfig::load_or_create(&self.base_dir);
        self.reset_buffer(self.detected_lang);
    }

    pub fn set_active_process(&mut self, proc_name: &str, current_lang: Lang) {
        self.active_rule = self.config.sequence_rule_for_process(proc_name);
        self.last_thai_char = '\0';
        self.last_auto_undo = None;
        self.reset_buffer(current_lang);
    }

    pub fn on_cursor_moved(&mut self, current_lang: Lang) {
        self.last_thai_char = '\0';
        self.last_auto_undo = None;
        self.reset_buffer(current_lang);
    }

    #[inline]
    pub fn can_manual_or_undo(&self) -> bool {
        !self.keys.is_empty() || self.last_auto_undo.is_some()
    }

    pub fn reset_buffer(&mut self, current_lang: Lang) {
        self.learn_this_en = false;
        self.whitespace_seen = false;
        self.editing = false;
        self.manual_only = false;
        self.learnable = true;
        self.current_cell.reset();
        self.eng_top_digits = 0;
        self.thai_screen_count = 0;
        self.thai_vowels = 0;
        self.thai_tone_marks = 0;
        self.before_buffer_thai = self.last_thai_char;
        self.keys.clear();
        self.begin_lang = current_lang;
        self.detected_lang = current_lang;
        self.eng_filter.reset();
        self.thai_filter.reset();
    }

    /// Handle `Shift + Backspace` (Undo most recent auto-correction OR manually flip current buffer).
    pub fn on_manual_switch_or_undo(&mut self) -> Option<CorrectionAction> {
        if self.config.mode == OperatingMode::Disabled {
            return None;
        }

        // Case 1: Undo an auto-correction if the user immediately hits Shift+Backspace!
        if let Some(undo) = self.last_auto_undo.take() {
            // Remember not to auto-switch this word again during this session
            self.ignored_words.insert(undo.original_text.trim().to_string());
            self.detected_lang = undo.original_lang;
            self.manual_only = true;
            return Some(CorrectionAction {
                target_lang: undo.original_lang,
                backspaces: undo.applied_screen_chars,
                replacement_text: undo.original_text,
                original_text: undo.applied_text,
                is_manual: true,
                is_undo: true,
            });
        }

        // Case 2: Manually flip the current word buffer
        if self.keys.is_empty() {
            return None;
        }

        self.manual_only = true;
        let target = self.detected_lang.opposite();
        let action = self.build_switch_action(target, true);

        // Learn manually switched word if valid
        if target == Lang::Thai {
            let th_word = self
                .thai_filter
                .buffer_str()
                .trim_end_matches(['ๆ', 'ฯ', '.', ',', ';', ':', '!', '?', ' '])
                .to_string();
            self.maybe_learn_word(Lang::Thai, &th_word);
        } else {
            let en_word = self
                .eng_filter
                .buffer_str()
                .trim_end_matches(['.', ',', ';', ':', '!', '?', ' '])
                .to_string();
            self.maybe_learn_word(Lang::English, &en_word);
        }

        Some(action)
    }

    /// Handle regular Backspace pressed by the user.
    pub fn on_backspace(&mut self, current_lang: Lang) {
        self.last_auto_undo = None;
        if self.keys.len() <= 1 {
            let prev = self.before_buffer_thai;
            self.reset_buffer(current_lang);
            self.last_thai_char = prev;
            if self.keys.is_empty() {
                self.learnable = false;
            }
            return;
        }

        self.keys.pop();
        self.learn_this_en = false;
        self.replay_keys_into_state();
    }

    /// Recomputes exact `ThaiCell`, vowel/tonemark counts, and both `WordFilter` states from `self.keys`.
    fn replay_keys_into_state(&mut self) {
        self.current_cell.reset();
        self.thai_screen_count = 0;
        self.thai_vowels = 0;
        self.thai_tone_marks = 0;
        self.eng_top_digits = 0;
        self.whitespace_seen = false;
        self.eng_filter.reset();
        self.thai_filter.reset();

        let allow_en_err = self.begin_lang == Lang::English;
        let allow_th_err = self.begin_lang == Lang::Thai;
        let mut last = self.before_buffer_thai;

        for k in &self.keys {
            if k.en_char == ' ' {
                self.whitespace_seen = true;
            }
            self.eng_filter.append_char(
                k.en_char,
                allow_en_err,
                false,
                &self.config.distance,
                &self.mapper,
            );
            self.thai_filter.append_char(
                k.th_char,
                allow_th_err,
                !allow_th_err,
                &self.config.distance,
                &self.mapper,
            );

            let delta = merge_thai_cell(last, k.th_char, self.active_rule, &mut self.current_cell);
            self.thai_screen_count += delta;
            if delta > 0 {
                last = k.th_char;
            }
            if is_thai_vowel(k.th_char) {
                self.thai_vowels += 1;
            }
            if is_thai_tone_mark(k.th_char) {
                self.thai_tone_marks += 1;
            }
            if k.is_top_row_digit {
                self.eng_top_digits += 1;
            } else {
                self.eng_top_digits = 0;
            }
        }
        self.last_thai_char = last;
    }

    /// Process one printable character keystroke `(en_char, th_char)` typed while OS keyboard is `active_lang`.
    pub fn on_printable_key(
        &mut self,
        active_lang: Lang,
        en_char: char,
        th_char: char,
        is_top_row_digit: bool,
    ) -> Option<CorrectionAction> {
        if self.config.mode == OperatingMode::Disabled {
            return None;
        }

        // Any subsequent normal keystroke commits/clears the immediate auto-undo slot
        self.last_auto_undo = None;

        if self.keys.is_empty() {
            self.begin_lang = active_lang;
            self.detected_lang = active_lang;
        } else if active_lang != self.detected_lang {
            // User manually switched Windows input language mid-stream
            self.reset_buffer(active_lang);
        }

        let actual_char = match active_lang {
            Lang::English => en_char,
            Lang::Thai => th_char,
        };

        // 1. Handle whitespace boundary (Space / Tab / Enter)
        if actual_char.is_whitespace() {
            if self.config.mode == OperatingMode::Auto
                && !self.editing
                && !self.manual_only
                && actual_char == ' '
                && self.keys.len() >= self.config.threshold.min_chars
            {
                if self.detected_lang == Lang::Thai
                    && !self.thai_filter.is_close_match
                    && self.eng_filter.is_close_match
                    && !self.is_ignored_current_buffer()
                {
                    self.keys.push(RecordedKey {
                        en_char: ' ',
                        th_char: ' ',
                        is_top_row_digit: false,
                    });
                    self.eng_filter.append_char(
                        ' ',
                        false,
                        false,
                        &self.config.distance,
                        &self.mapper,
                    );
                    self.thai_filter.append_char(
                        ' ',
                        true,
                        false,
                        &self.config.distance,
                        &self.mapper,
                    );
                    self.last_thai_char = ' ';
                    self.thai_screen_count += 1;
                    return Some(self.build_switch_action(Lang::English, false));
                } else if self.detected_lang == Lang::English
                    && !self.eng_filter.is_close_match
                    && self.learnable
                {
                    self.learn_this_en = true;
                }
            }

            self.last_thai_char = if actual_char == ' ' { ' ' } else { '\0' };

            if self.keys.is_empty() {
                self.reset_buffer(active_lang);
                return None;
            }

            if actual_char != ' ' {
                if self.learn_this_en {
                    let word = self
                        .eng_filter
                        .buffer_str()
                        .trim_end_matches(['.', ',', ';', ':', '!', '?', ' '])
                        .to_string();
                    self.maybe_learn_word(Lang::English, &word);
                }
                self.reset_buffer(active_lang);
                return None;
            }

            // Record trailing space so Shift+Backspace right after space still flips the word!
            self.whitespace_seen = true;
            self.manual_only = true;
            self.keys.push(RecordedKey {
                en_char: ' ',
                th_char: ' ',
                is_top_row_digit: false,
            });
            self.eng_filter
                .append_char(' ', true, false, &self.config.distance, &self.mapper);
            self.thai_filter
                .append_char(' ', true, false, &self.config.distance, &self.mapper);
            self.thai_screen_count += 1;
            return None;
        }

        // If user starts typing the NEXT word after space, finalize auto-learn and reset buffer for the new word
        if self.whitespace_seen {
            if self.learn_this_en {
                let word = self
                    .eng_filter
                    .buffer_str()
                    .trim_end_matches(['.', ',', ';', ':', '!', '?', ' '])
                    .to_string();
                self.maybe_learn_word(Lang::English, &word);
            }
            self.reset_buffer(active_lang);
        }

        // 2. Append printable character into buffer & filters
        self.keys.push(RecordedKey {
            en_char,
            th_char,
            is_top_row_digit,
        });

        if !self.editing {
            let allow_en_err = self.begin_lang == Lang::English;
            let allow_th_err = self.begin_lang == Lang::Thai;
            self.eng_filter.append_char(
                en_char,
                allow_en_err,
                false,
                &self.config.distance,
                &self.mapper,
            );
            self.thai_filter.append_char(
                th_char,
                allow_th_err,
                !allow_th_err,
                &self.config.distance,
                &self.mapper,
            );
        }

        let delta = merge_thai_cell(
            self.last_thai_char,
            th_char,
            self.active_rule,
            &mut self.current_cell,
        );
        self.thai_screen_count += delta;
        if delta > 0 {
            self.last_thai_char = th_char;
        }
        if is_thai_vowel(th_char) {
            self.thai_vowels += 1;
        }
        if is_thai_tone_mark(th_char) {
            self.thai_tone_marks += 1;
        }

        if is_top_row_digit {
            self.eng_top_digits += 1;
        } else {
            self.eng_top_digits = 0;
        }

        // 3. Evaluate Auto-Correction rules
        if self.config.mode != OperatingMode::Auto || self.editing || self.manual_only {
            self.detected_lang = active_lang;
            return None;
        }

        if self.is_ignored_current_buffer() {
            return None;
        }

        // Guard: Code/Email/URL/Parcel-Barcode tokens on English layout
        if active_lang == Lang::English {
            if self.config.guards.skip_code_identifiers {
                let en_buf = self.eng_filter.buffer_str();
                if en_buf.contains('_') || en_buf.contains('@') || en_buf.contains("://") {
                    self.manual_only = true;
                    return None;
                }
            }
            if Self::is_parcel_tracking_sequence(&self.keys) {
                self.manual_only = true;
                return None;
            }
        }

        // Rule A: Instant Correction Lists (`instant_en.txt` / `instant_th.txt`)
        if active_lang == Lang::Thai {
            let en_buf = self.eng_filter.buffer_str();
            let instant_hit = if en_buf.chars().count() >= 4 {
                self.instant_en.contains(&en_buf)
                    || self.instant_en.contains(&en_buf.to_ascii_lowercase())
            } else {
                self.instant_en.contains(&en_buf)
            };
            if instant_hit {
                self.manual_only = true;
                return Some(self.build_switch_action(Lang::English, false));
            }
        }
        if active_lang == Lang::English && self.instant_th.contains(&self.thai_filter.buffer_str()) {
            self.manual_only = true;
            return Some(self.build_switch_action(Lang::Thai, false));
        }

        let len = self.keys.len();

        // Rule A2: Pure numeric sequences & parcel tracking / waybill codes (e.g. `864969338586`, `JTTH209626326696`, `JT123456`)
        // Not capped at `max_chars = 8` so long barcodes/numbers up to 32 chars still convert cleanly.
        if active_lang == Lang::Thai && (3..=32).contains(&len) {
            let digit_keys = self.keys.iter().filter(|k| k.is_top_row_digit).count();
            let all_num_or_sep = self.keys[0].is_top_row_digit
                && digit_keys >= 3
                && self
                    .keys
                    .iter()
                    .all(|k| k.is_top_row_digit || k.en_char == '-');
            // Longest Thai word composed solely of top-row keys is 5 chars (`จตุตถ`), so >= 6 digits is unambiguously numeric.
            if all_num_or_sep && (len >= 6 || !self.thai_filter.is_close_prefix_match) {
                self.manual_only = true;
                return Some(self.build_switch_action(Lang::English, false));
            }

            if Self::is_parcel_tracking_sequence(&self.keys) && !self.thai_filter.is_close_prefix_match {
                self.manual_only = true;
                return Some(self.build_switch_action(Lang::English, false));
            }
        }

        let hard_max = self.config.threshold.max_chars.max(16);
        if len < self.config.threshold.min_chars || len > hard_max {
            self.detected_lang = active_lang;
            return None;
        }

        // Rule B: Asymmetric Dictionary & Prefix Matching within [min_chars ..= hard_max]
        let th_prefix_close = self.thai_filter.is_close_prefix_match;
        let mut en_prefix_close = self.eng_filter.is_close_prefix_match;

        let th_target_ok;
        let mut en_target_ok;
        if len < self.config.threshold.max_chars {
            th_target_ok = self.thai_filter.is_exact_match;
            en_target_ok = self.eng_filter.is_exact_match;
        } else {
            th_target_ok = th_prefix_close;
            en_target_ok = en_prefix_close;
        }

        // Top-row number sequence (`ๅ/-ภถ...` -> `12345...`)
        let all_digits = self.eng_top_digits == len;
        en_prefix_close |= all_digits;
        en_target_ok |= all_digits;

        if self.detected_lang == Lang::Thai && !th_prefix_close && en_target_ok {
            self.manual_only = true;
            return Some(self.build_switch_action(Lang::English, false));
        }

        let max_marks = if len <= 3 { 2 } else { (len * 2) / 3 + 1 };
        if self.detected_lang == Lang::English
            && !en_prefix_close
            && th_target_ok
            && (self.thai_vowels + self.thai_tone_marks) <= max_marks
        {
            self.manual_only = true;
            return Some(self.build_switch_action(Lang::Thai, false));
        }

        None
    }

    fn is_parcel_tracking_sequence(keys: &[RecordedKey]) -> bool {
        let len = keys.len();
        if !(4..=32).contains(&len) {
            return false;
        }
        if !keys
            .iter()
            .all(|k| k.en_char.is_ascii_alphanumeric() || k.en_char == '-')
        {
            return false;
        }
        let digit_count = keys.iter().filter(|k| k.is_top_row_digit).count();
        let alpha_count = keys.iter().filter(|k| k.en_char.is_ascii_alphabetic()).count();
        if digit_count < 2 || alpha_count < 1 {
            return false;
        }

        // Pattern 1: 2..=6 ASCII letters (e.g. JT, TH, JTTH, SPX, FRN, KER, LEX) followed by >= 2 digits
        let leading_alpha = keys
            .iter()
            .take_while(|k| k.en_char.is_ascii_alphabetic())
            .count();
        if (2..=6).contains(&leading_alpha) {
            let trailing_digits = keys[leading_alpha..]
                .iter()
                .take_while(|k| k.is_top_row_digit)
                .count();
            if trailing_digits >= 2 {
                return true;
            }
        }

        // Pattern 2: >= 2 leading digits followed by uppercase ASCII letter(s) and digit(s) (e.g. `512055T000007`)
        let leading_digits = keys.iter().take_while(|k| k.is_top_row_digit).count();
        if leading_digits >= 2
            && keys[leading_digits..]
                .iter()
                .any(|k| k.en_char.is_ascii_uppercase())
            && digit_count >= 3
        {
            return true;
        }

        false
    }

    #[inline]
    pub fn thai_screen_count(&self) -> i32 {
        self.thai_screen_count
    }

    #[inline]
    pub fn key_count(&self) -> usize {
        self.keys.len()
    }

    #[inline]
    pub fn mark_manual_only(&mut self) {
        self.manual_only = true;
    }

    #[inline]
    pub fn active_sequence_rule(&self) -> SequenceRule {
        self.active_rule
    }

    #[inline]
    pub fn last_thai_char(&self) -> char {
        self.last_thai_char
    }

    #[inline]
    pub fn current_thai_cell_state(&self) -> (char, ThaiCell) {
        (self.last_thai_char, self.current_cell)
    }

    #[inline]
    pub fn pre_switch_thai_state(&self) -> (char, ThaiCell) {
        self.pre_switch_thai_state
    }

    /// Determines whether a high-speed HID barcode scanner burst captured while on Thai layout
    /// should be converted into its English / numeric representation.
    pub fn should_convert_scanner_burst(
        &self,
        en_text: &str,
        th_text: &str,
        digit_count: usize,
    ) -> bool {
        let char_count = en_text.chars().count();
        if char_count < 3 {
            return false;
        }
        if self.ignored_words.contains(th_text.trim()) {
            return false;
        }

        // 1. Pure numeric / hyphenated / slash-separated number barcode (e.g. `864969338586`)
        if digit_count >= 3
            && en_text
                .chars()
                .all(|c| c.is_ascii_digit() || matches!(c, '-' | '/' | '.'))
        {
            return true;
        }

        // 2. Alphanumeric tracking / waybill / SKU barcode containing >= 1 letter and >= 1 digit
        //    (e.g. `JTTH209626326696`, `SPXTH049281723`, `TH0192837465A`, `512055T000007`, `FRN12055`)
        let has_alpha = en_text.chars().any(|c| c.is_ascii_alphabetic());
        if has_alpha
            && digit_count >= 1
            && en_text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/' | '.' | ':'))
        {
            return true;
        }

        // 3. Rapid ASCII code burst (>= 4 chars) whose Thai mapping is not a valid Thai word/prefix
        if char_count >= 4
            && en_text.chars().all(|c| c.is_ascii_graphic())
            && !self.thai_filter.matches_compound_or_prefix(th_text)
        {
            return true;
        }

        false
    }

    /// Commits a completed scanner-burst conversion into engine state, updating undo tracking and resetting buffer to English.
    pub fn commit_scanner_conversion(
        &mut self,
        leaked_backspaces: usize,
        original_th: String,
        replacement_en: String,
        has_trailing_submit: bool,
    ) -> CorrectionAction {
        let applied_screen_chars = replacement_en.chars().count();
        self.reset_buffer(Lang::English);
        self.last_thai_char = '\0';

        if !has_trailing_submit {
            self.last_auto_undo = Some(LastAutoUndo {
                original_lang: Lang::Thai,
                original_text: original_th.clone(),
                applied_text: replacement_en.clone(),
                applied_screen_chars,
            });
        } else {
            self.last_auto_undo = None;
        }

        CorrectionAction {
            target_lang: Lang::English,
            backspaces: leaked_backspaces,
            replacement_text: replacement_en,
            original_text: original_th,
            is_manual: false,
            is_undo: false,
        }
    }

    fn is_ignored_current_buffer(&self) -> bool {
        let current = match self.detected_lang {
            Lang::English => self.eng_filter.buffer_str(),
            Lang::Thai => self.thai_filter.buffer_str(),
        };
        self.ignored_words.contains(current.trim())
    }

    fn build_switch_action(&mut self, target_lang: Lang, is_manual: bool) -> CorrectionAction {
        let prev_lang = self.detected_lang;
        self.pre_switch_thai_state = (self.last_thai_char, self.current_cell);
        let backspaces = match prev_lang {
            Lang::English => self.keys.len(),
            Lang::Thai => self.thai_screen_count.max(0) as usize,
        };

        let (original_text, replacement_text) = match target_lang {
            Lang::Thai => (self.eng_filter.buffer_str(), self.thai_filter.buffer_str()),
            Lang::English => (self.thai_filter.buffer_str(), self.eng_filter.buffer_str()),
        };

        // Compute how many characters the NEW replacement text will occupy on screen (for Undo & WTT state!)
        let applied_screen_chars = match target_lang {
            Lang::English => {
                self.last_thai_char = '\0';
                self.current_cell.reset();
                self.thai_screen_count = 0;
                replacement_text.chars().count()
            }
            Lang::Thai => {
                let mut cell = ThaiCell::default();
                let mut last = self.before_buffer_thai;
                let mut count = 0i32;
                for ch in replacement_text.chars() {
                    let d = merge_thai_cell(last, ch, self.active_rule, &mut cell);
                    count += d;
                    if d > 0 {
                        last = ch;
                    }
                }
                self.last_thai_char = last;
                self.current_cell = cell;
                self.thai_screen_count = count;
                count.max(0) as usize
            }
        };

        self.detected_lang = target_lang;

        if !is_manual {
            self.last_auto_undo = Some(LastAutoUndo {
                original_lang: prev_lang,
                original_text: original_text.clone(),
                applied_text: replacement_text.clone(),
                applied_screen_chars,
            });
        } else {
            self.last_auto_undo = None;
        }

        CorrectionAction {
            target_lang,
            backspaces,
            replacement_text,
            original_text,
            is_manual,
            is_undo: false,
        }
    }

    fn maybe_learn_word(&mut self, lang: Lang, word: &str) {
        if !self.config.guards.auto_learn_english && lang == Lang::English {
            return;
        }
        let trimmed = word.trim();
        let char_count = trimmed.chars().count();
        if char_count < self.config.threshold.min_chars || char_count > 24 {
            return;
        }
        let valid = match lang {
            Lang::English => trimmed.chars().all(|c| c.is_ascii_alphabetic()),
            Lang::Thai => trimmed
                .chars()
                .all(|c| ('\u{0E01}'..='\u{0E4E}').contains(&c) && c != '฿'),
        };
        if !valid {
            return;
        }

        let (filter, fname) = match lang {
            Lang::English => (&mut self.eng_filter, "user_en.txt"),
            Lang::Thai => (&mut self.thai_filter, "user_th.txt"),
        };

        if filter.add_word(trimmed) {
            let path = self.base_dir.join("dict").join(fname);
            if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
                let _ = writeln!(file, "{}", trimmed.to_lowercase());
            }
        }
    }

    /// Helper for CLI / unit testing: feeds an entire string typed on `start_lang` and returns any triggered `CorrectionAction`.
    pub fn simulate_typing(&mut self, start_lang: Lang, typed_keys_en: &str) -> Option<CorrectionAction> {
        self.reset_buffer(start_lang);
        for ch in typed_keys_en.chars() {
            let (en_c, th_c) = if ch == ' ' {
                (' ', ' ')
            } else {
                let th = self.mapper.en_char_to_th(ch).unwrap_or(ch);
                (ch, th)
            };
            let is_digit = en_c.is_ascii_digit();
            if let Some(act) = self.on_printable_key(start_lang, en_c, th_c, is_digit) {
                return Some(act);
            }
        }
        None
    }
}
