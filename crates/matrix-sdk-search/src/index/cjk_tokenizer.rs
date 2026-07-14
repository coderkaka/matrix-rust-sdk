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
//! Elasticsearch's `cjk` analyzer (specifically, with its `outputUnigrams`
//! option on): adjacent CJK characters are indexed as overlapping
//! two-character pairs *and* every character is also indexed on its own,
//! stacked at the same position as the bigram starting there. Multi-character
//! queries build a phrase query over the bigrams (precise substring
//! matching); single-character queries still match via the co-located
//! unigrams, which bigram-only indexing can't support (a lone character is
//! essentially never its own isolated "run" in real prose). Non-CJK runs
//! (e.g. English words, IDs) fall back to simple whitespace/punctuation word
//! splitting, lowercased.

use tantivy_tokenizer_api::{Token, TokenStream, Tokenizer};

/// Name of the CJK tokenizer, as stored in the field's schema.
///
/// IMPORTANT: bump the version suffix whenever [`CjkBigramTokenizer`]'s output
/// changes. The tokenizer implementation isn't persisted with the index, but
/// the tokens it produced *are* frozen into the on-disk segments. If the
/// implementation changes while the name stays the same, the schema still
/// "matches", so old segments (indexed by the previous implementation) are
/// kept - and their stale tokens no longer line up with queries analysed by
/// the new implementation, silently making those documents unsearchable.
/// Changing the name makes the schema differ, which trips the index builder's
/// self-heal (wipe + rebuild) so every document is re-tokenised consistently.
pub(crate) const CJK_TOKENIZER_NAME: &str = "cjk_bigram_v2";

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
            // Find the extent of this maximal run of consecutive CJK characters.
            let mut run_end = i + 1;
            while run_end < chars.len() && is_cjk(chars[run_end].1) {
                run_end += 1;
            }

            for j in i..run_end {
                let (start, cj) = chars[j];

                // Always index the lone character (stacked at this slot alongside any bigram
                // below), so a single-character query still matches text embedded in a longer
                // run - a bigram-only index can't support that, since a lone CJK character is
                // essentially never its own isolated run in real prose.
                let unigram_end = chars.get(j + 1).map_or(text.len(), |&(b, _)| b);
                tokens.push(Token {
                    offset_from: start,
                    offset_to: unigram_end,
                    position,
                    text: cj.to_string(),
                    position_length: 1,
                });

                // Also index the overlapping bigram starting here, at the *same* position as
                // its own first character - Tantivy (like Lucene) allows multiple tokens to
                // share a position, so a phrase query built from a multi-character query can
                // match either the bigram or the lone unigram at each slot, whichever the
                // document has. A run of one character has no next character to pair with, so
                // no bigram is emitted for it.
                if j + 1 < run_end {
                    let (_, next_c) = chars[j + 1];
                    let bigram_end = chars.get(j + 2).map_or(text.len(), |&(b, _)| b);
                    tokens.push(Token {
                        offset_from: start,
                        offset_to: bigram_end,
                        position,
                        text: [cj, next_c].iter().collect(),
                        position_length: 1,
                    });
                }

                position += 1;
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
    fn cjk_run_produces_bigrams_and_unigrams_stacked_at_each_position() {
        assert_eq!(
            tokens_text("标的的进展"),
            vec!["标", "标的", "的", "的的", "的", "的进", "进", "进展", "展"]
        );
    }

    #[test]
    fn mixed_cjk_and_ascii() {
        assert_eq!(
            tokens_text("差事 #42 已完成"),
            vec!["差", "差事", "事", "42", "已", "已完", "完", "完成", "成"]
        );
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
    /// mid-message, not just when it's the entire (or trailing) text - this was broken before the
    /// tokenizer distinguished maximal CJK runs at all (every run's last character got a bogus
    /// extra trailing unigram that only lined up with a query's own trailing token when the
    /// substring was at a run's end).
    #[test]
    fn substring_query_aligns_with_the_same_text_embedded_mid_message() {
        let query_tokens = tokens_with_positions("新加坡");
        let doc_tokens = tokens_with_positions("关于新加坡的通知");

        // The query's bigrams (ignore the co-located unigrams for this check), in relative
        // position order.
        let query_bigrams: Vec<&str> =
            query_tokens.iter().filter(|(text, _)| text.chars().count() == 2).map(|(text, _)| text.as_str()).collect();
        assert_eq!(query_bigrams, vec!["新加", "加坡"]);

        // Those same two bigrams must appear at consecutive positions somewhere in the document.
        let doc_bigrams: Vec<(&str, usize)> = doc_tokens
            .iter()
            .filter(|(text, _)| text.chars().count() == 2)
            .map(|(text, position)| (text.as_str(), *position))
            .collect();
        let found_adjacent = doc_bigrams.windows(2).any(|window| {
            window[0].0 == query_bigrams[0]
                && window[1].0 == query_bigrams[1]
                && window[1].1 == window[0].1 + 1
        });
        assert!(found_adjacent, "query bigrams for 新加坡 must align consecutively in the document's tokens: {doc_bigrams:?}");
    }

    /// The single-character query gap the user reported: bigram-only indexing can't support
    /// single-character search at all, since a lone CJK character is essentially never its own
    /// isolated run in real prose. Each character is now also indexed as a standalone unigram, so
    /// a single-character query still matches text embedded in a longer run.
    #[test]
    fn single_character_query_matches_text_embedded_mid_message() {
        let doc_tokens = tokens_text("关于新加坡的通知");
        for query_char in ["新", "加", "坡"] {
            assert!(doc_tokens.contains(&query_char.to_string()), "expected {query_char:?} to be indexed as its own unigram in {doc_tokens:?}");
        }
    }
}
