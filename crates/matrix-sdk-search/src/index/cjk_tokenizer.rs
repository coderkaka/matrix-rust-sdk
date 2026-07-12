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
            let next_is_cjk = chars.get(i + 1).is_some_and(|&(_, next)| is_cjk(next));
            let (text_len, byte_end) = if next_is_cjk {
                let (_, c2) = chars[i + 1];
                let byte_end = chars.get(i + 2).map_or(text.len(), |&(b, _)| b);
                (Some([c, c2].iter().collect::<String>()), byte_end)
            } else {
                let byte_end = chars.get(i + 1).map_or(text.len(), |&(b, _)| b);
                (Some(c.to_string()), byte_end)
            };

            tokens.push(Token {
                offset_from: byte_start,
                offset_to: byte_end,
                position,
                text: text_len.expect("always Some"),
                position_length: 1,
            });
            position += 1;
            i += 1;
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

    #[test]
    fn cjk_text_produces_overlapping_bigrams() {
        // A trailing unigram is emitted for the run's last character too (it has no following
        // CJK partner), so single-character queries still match at the end of a run.
        assert_eq!(tokens_text("标的的进展"), vec!["标的", "的的", "的进", "进展", "展"]);
    }

    #[test]
    fn mixed_cjk_and_ascii() {
        assert_eq!(tokens_text("差事 #42 已完成"), vec!["差事", "事", "42", "已完", "完成", "成"]);
    }

    #[test]
    fn single_cjk_character_run() {
        assert_eq!(tokens_text("好"), vec!["好"]);
    }

    #[test]
    fn ascii_only_is_lowercased_and_word_split() {
        assert_eq!(tokens_text("Hello, World!"), vec!["hello", "world"]);
    }
}
