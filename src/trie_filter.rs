use crate::config::DistanceConfig;
use crate::layout::{CharDistanceKind, LayoutMapper};

#[derive(Clone, Copy, PartialEq, Eq)]
enum MemoState {
    Unknown,
    True,
    False,
}

struct FullTrieNode {
    children: Vec<(char, u32)>,
    is_word: bool,
}

impl FullTrieNode {
    fn new() -> Self {
        Self {
            children: Vec::new(),
            is_word: false,
        }
    }

    #[inline]
    fn find_child(&self, c: char) -> Option<u32> {
        self.children
            .binary_search_by_key(&c, |&(k, _)| k)
            .ok()
            .map(|idx| self.children[idx].1)
    }

    fn get_or_insert_child(&mut self, c: char, next_id: u32) -> (u32, bool) {
        match self.children.binary_search_by_key(&c, |&(k, _)| k) {
            Ok(idx) => (self.children[idx].1, false),
            Err(idx) => {
                self.children.insert(idx, (c, next_id));
                (next_id, true)
            }
        }
    }
}

struct SuffixEntry {
    chars: Vec<char>,
    valid: bool,
    dist: [Vec<f64>; 2],
}

impl SuffixEntry {
    fn new(chars: Vec<char>, tolerance: usize) -> Self {
        let len = chars.len() + tolerance + 1;
        Self {
            chars,
            valid: true,
            dist: [vec![f64::MAX; len], vec![f64::MAX; len]],
        }
    }

    #[inline]
    fn reset(&mut self) {
        self.valid = true;
        self.dist[0].fill(f64::MAX);
        self.dist[1].fill(f64::MAX);
    }
}

struct FuzzyTrieNode {
    key: char,
    children: Vec<(char, u32)>,
    suffixes: Vec<u32>,
    valid: bool,
    dist: [f64; 2],
}

impl FuzzyTrieNode {
    fn new(key: char) -> Self {
        Self {
            key,
            children: Vec::new(),
            suffixes: Vec::new(),
            valid: true,
            dist: [f64::MAX, f64::MAX],
        }
    }

    fn get_or_insert_child(&mut self, c: char, next_id: u32) -> (u32, bool) {
        match self.children.binary_search_by_key(&c, |&(k, _)| k) {
            Ok(idx) => (self.children[idx].1, false),
            Err(idx) => {
                self.children.insert(idx, (c, next_id));
                (next_id, true)
            }
        }
    }
}

/// Asymmetric Incremental Language Filter:
/// - When `allow_error == true` (active language): uses Hybrid Trie + Suffix Rolling-Row Weighted Levenshtein DP with pruning.
/// - When `allow_error == false` (opposite language): uses exact prefix/word matching on `full_nodes`, optionally with Memoized DP compound word composition (`composable == true` for Thai).
pub struct WordFilter {
    max_depth: usize,
    tolerance: usize,
    full_nodes: Vec<FullTrieNode>,
    fuzzy_nodes: Vec<FuzzyTrieNode>,
    suffixes: Vec<SuffixEntry>,

    // Per-word buffer state
    raw_input: Vec<char>,
    lower_chars: Vec<char>,
    buffer_offset: usize,
    exact_cursor: Option<u32>,

    pub is_close_match: bool,
    pub is_exact_match: bool,
    pub is_close_prefix_match: bool,
    pub is_exact_prefix_match: bool,
    exact_distance: f64,
    best_distance: f64,
}

impl WordFilter {
    pub fn new(max_depth: usize, tolerance: usize) -> Self {
        let mut filter = Self {
            max_depth,
            tolerance,
            full_nodes: vec![FullTrieNode::new()],
            fuzzy_nodes: vec![FuzzyTrieNode::new('\0')],
            suffixes: Vec::new(),
            raw_input: Vec::with_capacity(32),
            lower_chars: Vec::with_capacity(32),
            buffer_offset: 0,
            exact_cursor: Some(0),
            is_close_match: false,
            is_exact_match: false,
            is_close_prefix_match: true,
            is_exact_prefix_match: true,
            exact_distance: f64::MAX,
            best_distance: f64::MAX,
        };
        filter.reset();
        filter
    }

    pub fn load_words_from_str(&mut self, content: &str) {
        for line in content.lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() && !trimmed.starts_with('#') {
                self.add_word(trimmed);
            }
        }
        self.reset();
    }

    pub fn add_word(&mut self, word: &str) -> bool {
        let chars: Vec<char> = word
            .trim()
            .chars()
            .map(|c| c.to_lowercase().next().unwrap_or(c))
            .collect();
        if chars.is_empty() {
            return false;
        }

        // 1. Insert into full exact Trie (check duplicate simultaneously)
        let mut cur = 0u32;
        for &c in &chars {
            let next_id = self.full_nodes.len() as u32;
            let (child_id, created) = self.full_nodes[cur as usize].get_or_insert_child(c, next_id);
            if created {
                self.full_nodes.push(FullTrieNode::new());
            }
            cur = child_id;
        }
        if self.full_nodes[cur as usize].is_word {
            return false;
        }
        self.full_nodes[cur as usize].is_word = true;

        // 2. Insert into Hybrid Fuzzy Trie (depth <= max_depth) + SuffixEntry
        let split = chars.len().min(self.max_depth);
        let mut fcur = 0u32;
        for &c in &chars[..split] {
            let next_id = self.fuzzy_nodes.len() as u32;
            let (child_id, created) =
                self.fuzzy_nodes[fcur as usize].get_or_insert_child(c, next_id);
            if created {
                self.fuzzy_nodes.push(FuzzyTrieNode::new(c));
            }
            fcur = child_id;
        }
        let sfx_id = self.suffixes.len() as u32;
        self.suffixes
            .push(SuffixEntry::new(chars[split..].to_vec(), self.tolerance));
        self.fuzzy_nodes[fcur as usize].suffixes.push(sfx_id);
        true
    }

    pub fn contains_exact(&self, word: &str) -> bool {
        let mut cur = 0u32;
        for c in word.trim().chars().map(|ch| ch.to_lowercase().next().unwrap_or(ch)) {
            match self.full_nodes[cur as usize].find_child(c) {
                Some(next) => cur = next,
                None => return false,
            }
        }
        self.full_nodes[cur as usize].is_word
    }

    pub fn reset(&mut self) {
        self.raw_input.clear();
        self.lower_chars.clear();
        self.buffer_offset = 0;
        self.exact_cursor = Some(0);
        self.is_close_match = false;
        self.is_exact_match = false;
        self.is_close_prefix_match = true;
        self.is_exact_prefix_match = true;
        self.exact_distance = f64::MAX;
        self.best_distance = f64::MAX;

        for node in &mut self.fuzzy_nodes {
            node.valid = true;
            node.dist = [f64::MAX, f64::MAX];
        }
        self.fuzzy_nodes[0].dist[0] = 0.0;

        for sfx in &mut self.suffixes {
            sfx.reset();
        }
    }

    #[inline]
    pub fn buffer_str(&self) -> String {
        self.raw_input.iter().collect()
    }

    #[inline]
    pub fn char_len(&self) -> usize {
        self.raw_input.len()
    }

    #[inline]
    fn is_leading_quote_or_open_punct(c: char) -> bool {
        matches!(c, '"' | '\'' | '(' | '[' | '{' | '“' | '‘')
    }

    pub fn append_char(
        &mut self,
        raw_c: char,
        allow_error: bool,
        composable: bool,
        dist_cfg: &DistanceConfig,
        mapper: &LayoutMapper,
    ) {
        self.raw_input.push(raw_c);
        let c = raw_c.to_lowercase().next().unwrap_or(raw_c);
        self.lower_chars.push(c);

        if c.is_whitespace() {
            return;
        }

        if !allow_error {
            if !self.is_exact_prefix_match {
                return;
            }
            if self.lower_chars.len() == 1 && Self::is_leading_quote_or_open_punct(c) {
                self.buffer_offset = 1;
                return;
            }
            if composable {
                let (prefix_ok, exact_ok) = self.try_compose();
                self.is_exact_prefix_match = prefix_ok;
                self.is_close_prefix_match = prefix_ok;
                self.is_exact_match = exact_ok;
                self.is_close_match = exact_ok;
            } else if let Some(cur) = self.exact_cursor {
                if let Some(next) = self.full_nodes[cur as usize].find_child(c) {
                    self.exact_cursor = Some(next);
                    let is_word = self.full_nodes[next as usize].is_word;
                    self.is_exact_match = is_word;
                    self.is_close_match = is_word;
                } else {
                    self.exact_cursor = None;
                    self.is_exact_prefix_match = false;
                    self.is_close_prefix_match = false;
                    self.is_exact_match = false;
                    self.is_close_match = false;
                }
            }
            return;
        }

        // Fuzzy Weighted Edit Distance mode (`allow_error == true`)
        let len = self.lower_chars.len();
        let curr = len & 1;
        let prev = 1 - curr;

        self.exact_distance = f64::MAX;
        self.best_distance = f64::MAX;

        self.fuzzy_nodes[0].dist[curr] =
            if len == 1 && Self::is_leading_quote_or_open_punct(c) {
                0.0
            } else {
                len as f64
            };

        let root_dist = self.fuzzy_nodes[0].dist[curr];
        let root_children: Vec<(char, u32)> = self.fuzzy_nodes[0].children.clone();
        for (_, child_id) in root_children {
            if self.fuzzy_nodes[child_id as usize].valid {
                self.calculate_node_distance(
                    child_id as usize,
                    0,
                    1,
                    c,
                    len,
                    curr,
                    prev,
                    root_dist,
                    dist_cfg,
                    mapper,
                );
            }
        }

        let allowed_threshold = (len as f64) * dist_cfg.quota_per_char;
        self.is_close_match = self.exact_distance < allowed_threshold;
        self.is_exact_match = self.exact_distance < 1e-6;
        self.is_close_prefix_match = self.best_distance < allowed_threshold;
        self.is_exact_prefix_match = self.best_distance < 1e-6;
    }

    #[allow(clippy::too_many_arguments)]
    fn calculate_node_distance(
        &mut self,
        node_idx: usize,
        parent_idx: usize,
        depth: usize,
        c: char,
        input_len: usize,
        curr: usize,
        prev: usize,
        min_so_far: f64,
        dist_cfg: &DistanceConfig,
        mapper: &LayoutMapper,
    ) -> bool {
        let node_key = self.fuzzy_nodes[node_idx].key;
        let parent_curr = self.fuzzy_nodes[parent_idx].dist[curr];
        let parent_prev = self.fuzzy_nodes[parent_idx].dist[prev];
        let self_prev = self.fuzzy_nodes[node_idx].dist[prev];

        let node_curr = if depth > input_len + self.tolerance {
            parent_curr.saturating_add_one()
        } else if c == node_key {
            parent_prev
        } else {
            let sub_cost = Self::change_cost(c, node_key, dist_cfg, mapper);
            let ins = parent_curr.saturating_add_one();
            let sub = if parent_prev == f64::MAX {
                f64::MAX
            } else {
                parent_prev + sub_cost
            };
            let del = self_prev.saturating_add_one();
            ins.min(sub).min(del)
        };

        self.fuzzy_nodes[node_idx].dist[curr] = node_curr;
        let min_dist = min_so_far.min(node_curr);

        let has_suffixes = !self.fuzzy_nodes[node_idx].suffixes.is_empty();
        let mut node_valid = !has_suffixes;

        if has_suffixes {
            let sfx_len = self.fuzzy_nodes[node_idx].suffixes.len();
            for s_i in 0..sfx_len {
                let sfx_id = self.fuzzy_nodes[node_idx].suffixes[s_i] as usize;
                if !self.suffixes[sfx_id].valid {
                    continue;
                }
                let sfx = &mut self.suffixes[sfx_id];
                let mut row_min = min_dist;
                sfx.dist[curr][0] = node_curr;
                sfx.dist[prev][0] = self_prev;

                let tail_len = sfx.chars.len();
                let mut i = 1usize;
                while i <= tail_len && depth + i <= input_len + self.tolerance {
                    let sc = sfx.chars[i - 1];
                    let val = if c == sc {
                        sfx.dist[prev][i - 1]
                    } else {
                        let sub_cost = Self::change_cost(c, sc, dist_cfg, mapper);
                        let ins = sfx.dist[curr][i - 1].saturating_add_one();
                        let sub = if sfx.dist[prev][i - 1] == f64::MAX {
                            f64::MAX
                        } else {
                            sfx.dist[prev][i - 1] + sub_cost
                        };
                        let del = sfx.dist[prev][i].saturating_add_one();
                        ins.min(sub).min(del)
                    };
                    sfx.dist[curr][i] = val;
                    row_min = row_min.min(val);
                    i += 1;
                }
                while i <= tail_len {
                    let val = sfx.dist[curr][i - 1].saturating_add_one();
                    sfx.dist[curr][i] = val;
                    row_min = row_min.min(val);
                    i += 1;
                }

                let end_dist = sfx.dist[curr][tail_len];
                if end_dist < self.exact_distance {
                    self.exact_distance = end_dist;
                }
                if row_min < self.best_distance {
                    self.best_distance = row_min;
                }

                let total_word_len = (depth + tail_len) as f64;
                sfx.valid = row_min < dist_cfg.quota_per_char * total_word_len;
                node_valid |= sfx.valid;
            }
        }

        let children_count = self.fuzzy_nodes[node_idx].children.len();
        if children_count > 0 && !has_suffixes {
            node_valid = false;
        }
        for c_i in 0..children_count {
            let child_id = self.fuzzy_nodes[node_idx].children[c_i].1 as usize;
            if self.fuzzy_nodes[child_id].valid {
                let child_ok = self.calculate_node_distance(
                    child_id,
                    node_idx,
                    depth + 1,
                    c,
                    input_len,
                    curr,
                    prev,
                    min_dist,
                    dist_cfg,
                    mapper,
                );
                node_valid |= child_ok;
            }
        }

        self.fuzzy_nodes[node_idx].valid = node_valid;
        node_valid
    }

    #[inline]
    fn change_cost(a: char, b: char, dist_cfg: &DistanceConfig, mapper: &LayoutMapper) -> f64 {
        match mapper.distance_kind(a, b) {
            Some(CharDistanceKind::AdjacentColumn) => dist_cfg.adjacent_column,
            Some(CharDistanceKind::ShiftMismatch) => dist_cfg.shift_mismatch,
            None => dist_cfg.substitution,
        }
    }

    /// Pure read-only check whether `text` is a valid word, compound Thai word, or prefix in `full_nodes`.
    pub fn matches_compound_or_prefix(&self, text: &str) -> bool {
        let chars: Vec<char> = text
            .chars()
            .filter(|c| !c.is_whitespace())
            .map(|c| c.to_lowercase().next().unwrap_or(c))
            .collect();
        if chars.is_empty() {
            return false;
        }
        let mut memo = vec![(MemoState::Unknown, false); chars.len() + 1];
        self.compose_slice_from(&chars, 0, &mut memo).0
    }

    fn compose_slice_from(
        &self,
        chars: &[char],
        start: usize,
        memo: &mut [(MemoState, bool)],
    ) -> (bool, bool) {
        if memo[start].0 != MemoState::Unknown {
            return (memo[start].0 == MemoState::True, memo[start].1);
        }
        let n = chars.len();
        if start == n {
            memo[start] = (MemoState::True, true);
            return (true, true);
        }
        let mut prefix_ok = false;
        let mut exact_ok = false;
        let mut cur = 0u32;
        let mut idx = start;
        while !exact_ok && idx < n {
            if let Some(next) = self.full_nodes[cur as usize].find_child(chars[idx]) {
                cur = next;
                if self.full_nodes[cur as usize].is_word {
                    let (sub_prefix, sub_exact) = self.compose_slice_from(chars, idx + 1, memo);
                    prefix_ok |= sub_prefix;
                    exact_ok |= sub_exact;
                }
                idx += 1;
            } else {
                break;
            }
        }
        prefix_ok |= idx == n;
        memo[start] = (
            if prefix_ok {
                MemoState::True
            } else {
                MemoState::False
            },
            exact_ok,
        );
        (prefix_ok, exact_ok)
    }

    /// Memoized DP compound word composition (`TryCompose`):
    /// Returns `(is_valid_compound_prefix, is_exact_compound_words)`.
    fn try_compose(&self) -> (bool, bool) {
        let n = self.lower_chars.len();
        if self.buffer_offset >= n {
            return (true, false);
        }
        let mut memo = vec![(MemoState::Unknown, false); n + 1];
        self.try_compose_from(self.buffer_offset, &mut memo)
    }

    fn try_compose_from(&self, start: usize, memo: &mut [(MemoState, bool)]) -> (bool, bool) {
        if memo[start].0 != MemoState::Unknown {
            return (memo[start].0 == MemoState::True, memo[start].1);
        }
        let n = self.lower_chars.len();
        if start == n {
            memo[start] = (MemoState::True, true);
            return (true, true);
        }

        let mut prefix_ok = false;
        let mut exact_ok = false;
        let mut cur = 0u32;
        let mut idx = start;

        while !exact_ok && idx < n {
            if let Some(next) = self.full_nodes[cur as usize].find_child(self.lower_chars[idx]) {
                cur = next;
                if self.full_nodes[cur as usize].is_word {
                    let (sub_prefix, sub_exact) = self.try_compose_from(idx + 1, memo);
                    prefix_ok |= sub_prefix;
                    exact_ok |= sub_exact;
                }
                idx += 1;
            } else {
                break;
            }
        }
        // If `idx == n`, the remaining tail `[start..n]` is a valid prefix of at least one word in `full_nodes`!
        prefix_ok |= idx == n;

        memo[start] = (
            if prefix_ok {
                MemoState::True
            } else {
                MemoState::False
            },
            exact_ok,
        );
        (prefix_ok, exact_ok)
    }
}

trait SaturatingAddOne {
    fn saturating_add_one(self) -> f64;
}

impl SaturatingAddOne for f64 {
    #[inline]
    fn saturating_add_one(self) -> f64 {
        if self == f64::MAX {
            f64::MAX
        } else {
            self + 1.0
        }
    }
}
