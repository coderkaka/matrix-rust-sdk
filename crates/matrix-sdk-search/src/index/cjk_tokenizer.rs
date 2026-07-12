// Copyright 2026 The Matrix.org Foundation C.I.C.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! A tokenizer that makes CJK (Chinese/Japanese/Korean) message content
//! searchable.
//!
//! Tantivy's default tokenizer only splits on whitespace and punctuation, which
//! works for space-delimited languages but not for CJK text, where words run
//! together with no separators at all (e.g. "关于标的的进展"). Left as-is, an
//! entire run of CJK characters between two separators becomes a single,
//! effectively unsearchable token.
//!
//! This mirrors the well-known "CJK bigram" technique used by Lucene/
//! Elasticsearch's `cjk` analyzer: adjacent CJK characters are indexed as
//! overlapping two-character pairs, so a query for any two consecutive CJK
//! characters that appear together in the source text will match. Non-CJK
//! runs (e.g. English words, IDs) fall back to simple whitespace/punctuation
//! word splitting, lowercased.

use tantivy_tokenizer_api::{Token, TokenStream, Tokenizer};

pub(crate) const CJK_TOKENIZER_NAME: &str = "cjk_bigram";

#[derive(Clone, Default)]
pub(crate) struct CjkBigramTokenizer;

impl Tokenizer for CjkBigramTokenizer {
    type TokenStream<'a> = CjkBigramTokenStream;

    fn token_stream<'a>(&'a mut self, text: &'a str) -> Self::TokenStream<'a> {
        CjkBigramTokenStream { tokens: tokenize(text), index: 0 }
    }
}

pub(crate) struct CjkBigramTokenStream {
    tokens: Vec<Token>,
    index: usize,
}

impl TokenStream for CjkBigramTokenStream {
    fn advance(&mut self) -> bool {
        if self.index < self.tokens.len() {
            self.index += 1;
            true
        } else {
            false
        }
    }

    fn token(&self) -> &Token {
        &self.tokens[self.index - 1]
    }

    fn token_mut(&mut self) -> &mut Token {
        &mut self.tokens[self.index - 1]
    }
}

/// Ranges covering the CJK ideograph/kana/hangul blocks that run together
/// without whitespace in normal prose.
fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x4E00..=0x9FFF   // CJK Unified Ideographs
        | 0x3400..=0x4DBF // CJK Unified Ideographs Extension A
        | 0x3040..=0x309F // Hiragana
        | 0x30A0..=0x30FF // Katakana
        | 0xAC00..=0xD7AF // Hangul Syllables
    )
}

fn tokenize(text: &str) -> Vec<Token> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut tokens = Vec::new();
    let mut position = 0usize;
    let mut i = 0usize;

    while i < chars.len() {
        let (byte_start, c) = chars[i];

        if is_cjk(c) {
            // Find the extent of this maximal run of consecutive CJK characters, so a query
            // tokenized the same way builds a phrase query whose adjacent-bigram alignment
            // matches the substring wherever it occurs - not just at a run's end. A run of one
            // character has no bigram partner and is kept as a unigram; a run of two or more is
            // *only* overlapping bigrams, with no extra trailing unigram for the last character
            // (that character is already covered by the final bigram).
            let mut run_end = i + 1;
            while run_end < chars.len() && is_cjk(chars[run_end].1) {
                run_end += 1;
            }
            let run_len = run_end - i;

            if run_len == 1 {
                let byte_end = chars.get(i + 1).map_or(text.len(), |&(b, _)| b);
                tokens.push(Token {
                    offset_from: byte_start,
                    offset_to: byte_end,
                    position,
                    text: c.to_string(),
                    position_length: 1,
                });
                position += 1;
            } else {
                for j in i..run_end - 1 {
                    let (start, c1) = chars[j];
                    let (_, c2) = chars[j + 1];
                    let end = chars.get(j + 2).map_or(text.len(), |&(b, _)| b);
                    tokens.push(Token {
                        offset_from: start,
                        offset_to: end,
                        position,
                        text: [c1, c2].iter().collect(),
                        position_length: 1,
                    });
                    position += 1;
                }
            }

            i = run_end;
        } else if c.is_alphanumeric() {
            let mut j = i;
            while j < chars.len() && !is_cjk(chars[j].1) && chars[j].1.is_alphanumeric() {
                j += 1;
            }
            let byte_end = chars.get(j).map_or(text.len(), |&(b, _)| b);
            tokens.push(Token {
                offset_from: byte_start,
                offset_to: byte_end,
                position,
                text: text[byte_start..byte_end].to_lowercase(),
                position_length: 1,
            });
            position += 1;
            i = j;
        } else {
            // Whitespace/punctuation: not indexed, matching the default tokenizer's behaviour.
            i += 1;
        }
    }

    tokens
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens_text(text: &str) -> Vec<String> {
        let mut tokenizer = CjkBigramTokenizer;
        let mut stream = tokenizer.token_stream(text);
        let mut result = Vec::new();
        while stream.advance() {
            result.push(stream.token().text.clone());
        }
        result
    }

    /// (text, position) pairs, so tests can assert positions are consecutive - this is what a
    /// phrase query built from the same tokenizer at search time relies on to match.
    fn tokens_with_positions(text: &str) -> Vec<(String, usize)> {
        let mut tokenizer = CjkBigramTokenizer;
        let mut stream = tokenizer.token_stream(text);
        let mut result = Vec::new();
        while stream.advance() {
            let token = stream.token();
            result.push((token.text.clone(), token.position));
        }
        result
    }

    #[test]
    fn cjk_run_produces_only_overlapping_bigrams_no_trailing_unigram() {
        assert_eq!(tokens_text("标的的进展"), vec!["标的", "的的", "的进", "进展"]);
    }

    #[test]
    fn mixed_cjk_and_ascii() {
        assert_eq!(tokens_text("差事 #42 已完成"), vec!["差事", "42", "已完", "完成"]);
    }

    #[test]
    fn single_cjk_character_run_is_kept_as_a_unigram() {
        assert_eq!(tokens_text("好"), vec!["好"]);
    }

    #[test]
    fn ascii_only_is_lowercased_and_word_split() {
        assert_eq!(tokens_text("Hello, World!"), vec!["hello", "world"]);
    }

    /// Regression test: a query for "新加坡" must align with the same substring appearing
    /// mid-message, not just when it's the entire (or trailing) text. Before this fix, the
    /// trailing character of *every* run got an extra unigram token, which only lined up with a
    /// query's own trailing unigram when the substring was at a run's end - real messages almost
    /// always continue past it (e.g. "...新加坡的天气"), so the phrase query built from the query
    /// text ("新加"@0, "加坡"@1, "坡"@2) never matched the document's tokens ("新加"@k, "加坡"@k+1,
    /// "坡的"@k+2 - no bare "坡" at k+2).
    #[test]
    fn substring_query_aligns_with_the_same_text_embedded_mid_message() {
        let query_tokens = tokens_with_positions("新加坡");
        let doc_tokens = tokens_with_positions("关于新加坡的通知");

        // The query's bigrams, in relative position order.
        let query_bigrams: Vec<&str> = query_tokens.iter().map(|(text, _)| text.as_str()).collect();
        assert_eq!(query_bigrams, vec!["新加", "加坡"]);

        // Those same two bigrams must appear at consecutive positions somewhere in the document.
        let doc_bigrams: Vec<(&str, usize)> =
            doc_tokens.iter().map(|(text, position)| (text.as_str(), *position)).collect();
        let found_adjacent = doc_bigrams.windows(2).any(|window| {
            window[0].0 == query_bigrams[0]
                && window[1].0 == query_bigrams[1]
                && window[1].1 == window[0].1 + 1
        });
        assert!(found_adjacent, "query bigrams for 新加坡 must align consecutively in the document's tokens: {doc_bigrams:?}");
    }
}
