use inpx_catalog::Result;
use inpx_catalog::reader_document::{SpeechPart, speech_anchor_key};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Options {
    pitch: Pitch,
    sentence_pause_ms: Option<u64>,
    paragraph_pause_ms: Option<u64>,
    chapter_pause_ms: Option<u64>,
    dictionary: String,
}

#[derive(Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Pitch {
    XLow,
    Low,
    #[default]
    Medium,
    High,
    XHigh,
}

impl Options {
    pub(super) fn parse(value: Option<&Value>) -> Result<Option<Self>> {
        let Some(value) = value else { return Ok(None) };
        if !value.is_object() {
            return Err("Некорректные настройки озвучки.".into());
        }
        let pitch = match value.get("pitch").map(Value::as_str) {
            Some(Some("x-low")) => Pitch::XLow,
            Some(Some("low")) => Pitch::Low,
            None | Some(Some("medium")) => Pitch::Medium,
            Some(Some("high")) => Pitch::High,
            Some(Some("x-high")) => Pitch::XHigh,
            _ => return Err("Неизвестная высота голоса.".into()),
        };
        let pause = |key: &str, max| -> Result<Option<u64>> {
            let value = &value[key];
            if value.is_null() {
                return Ok(None);
            }
            value
                .as_f64()
                .filter(|n| n.fract() == 0.0 && *n >= 0.0 && *n <= max)
                .map(|n| Some(n as u64))
                .ok_or_else(|| "Недопустимая длительность паузы.".into())
        };
        let result = Self {
            pitch,
            sentence_pause_ms: pause("sentencePauseMs", 2000.0)?,
            paragraph_pause_ms: pause("paragraphPauseMs", 5000.0)?,
            chapter_pause_ms: pause("chapterPauseMs", 10000.0)?,
            dictionary: dictionary(value.get("dictionary"))?,
        };
        Ok((result != Self::default()).then_some(result))
    }
}

pub(super) fn russian(ch: char) -> bool {
    matches!(ch, 'а'..='я' | 'А'..='Я' | 'ё' | 'Ё')
}

fn dictionary(value: Option<&Value>) -> Result<String> {
    let Some(value) = value else {
        return Ok(String::new());
    };
    let value = value.as_str().ok_or("Словарь должен быть текстом.")?;
    if value.encode_utf16().count() > 10000 {
        return Err("Словарь слишком большой (до 10 000 символов).".into());
    }
    let mut seen = HashSet::new();
    let mut rules = Vec::new();
    let valid = |ch: char| ch.is_alphanumeric() || " '’.-".contains(ch);
    for line in value.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let error = "Словарь: одна строка «слово = произношение», + перед ударной гласной.";
        let (word, pronunciation) = line.split_once('=').ok_or(error)?;
        let (word, pronunciation) = (word.trim(), pronunciation.trim());
        if word.is_empty()
            || word.encode_utf16().count() > 100
            || !word.chars().all(valid)
            || pronunciation.encode_utf16().count() > 200
            || !pronunciation.chars().any(russian)
            || !pronunciation
                .chars()
                .all(|ch| valid(ch) || "+,!?".contains(ch))
            || pronunciation
                .split('+')
                .skip(1)
                .any(|part| !part.starts_with(|ch| "аеёиоуыэюяАЕЁИОУЫЭЮЯ".contains(ch)))
        {
            return Err(error.into());
        }
        if !seen.insert(word.to_lowercase()) {
            return Err(format!("В словаре повторяется «{word}».").into());
        }
        rules.push(format!("{word} = {pronunciation}"));
    }
    if rules.len() > 100 {
        return Err("В словаре допускается до 100 замен.".into());
    }
    Ok(rules.join("\n"))
}

pub(super) fn chapters(
    parts: &[SpeechPart],
    anchor: &Value,
) -> Result<(Vec<Value>, Option<usize>, usize)> {
    let mut characters = 0;
    let mut full = String::new();
    let mut source_offset = 0;
    let mut starts = Vec::with_capacity(parts.len());
    let chapters = parts.iter().enumerate().map(|(index, part)| {
        starts.push(full.len());
        let count = part.text.encode_utf16().count();
        characters += count;
        let text = part.text.split_whitespace().collect::<Vec<_>>().join(" ");
        let snippet = truncate(&text, 180);
        let chapter = json!({"index":index,"title":part.title,"characters":count,"chapterEnd":part.chapter_end,
            "anchor":{"textSnippet":snippet,"textOffset":-1,"sourceOffset":source_offset}});
        let key = speech_anchor_key(&part.text);
        source_offset += key.encode_utf16().count();
        full.push_str(&key);
        chapter
    }).collect();
    let start = if anchor.is_null() || anchor == false || anchor == "" {
        None
    } else {
        Some(locate(&full, source_offset, &starts, anchor)?)
    };
    Ok((chapters, start, characters))
}

fn locate(full: &str, total: usize, starts: &[usize], anchor: &Value) -> Result<usize> {
    let snippet = speech_anchor_key(truncate(
        anchor["textSnippet"].as_str().unwrap_or_default(),
        500,
    ));
    let length = snippet.encode_utf16().count();
    if length < 8 {
        return Err("Не удалось определить место в тексте. Выберите фрагмент вручную".into());
    }
    let target = number(&anchor["sourceOffset"])
        .filter(|value| *value >= 0.0)
        .or_else(|| {
            number(&anchor["percent"]).map(|value| value.clamp(0.0, 100.0) * total as f64 / 100.0)
        })
        .unwrap_or_default();
    for limit in [120, 64, 24] {
        let needle = truncate(&snippet, limit);
        let mut offset = 0;
        let mut previous = 0;
        let mut nearest = None;
        for (index, _) in full.match_indices(needle) {
            offset += full[previous..index].encode_utf16().count();
            previous = index;
            let distance = (target - offset as f64).abs();
            if nearest.is_none_or(|(best, _)| distance < best) {
                nearest = Some((distance, index));
            }
            if offset as f64 >= target {
                break;
            }
        }
        if let Some((_, index)) = nearest {
            return Ok(starts
                .partition_point(|start| *start <= index)
                .saturating_sub(1));
        }
    }
    Err("Не удалось найти место в озвучке. Выберите фрагмент вручную".into())
}

fn truncate(value: &str, limit: usize) -> &str {
    let mut length = 0;
    let end = value.char_indices().find_map(|(index, ch)| {
        length += ch.len_utf16();
        (length > limit).then_some(index)
    });
    &value[..end.unwrap_or(value.len())]
}

pub(super) fn number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse().ok())
        .filter(|value| value.is_finite())
}

const MAX_STRIPPED_ID3_BYTES: usize = 16 * 1024 * 1024;

pub(super) fn split_openai_chunks(text: &str, max_chars: usize) -> Vec<String> {
    let limit = max_chars.max(1);
    let mut paragraphs = Vec::new();
    let mut current = String::new();
    for line in text.split('\n') {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            flush_paragraph(&mut paragraphs, &mut current);
        } else {
            if !current.is_empty() {
                current.push(' ');
            }
            push_sanitized_whitespace(&mut current, trimmed);
        }
    }
    flush_paragraph(&mut paragraphs, &mut current);

    let mut chunks = Vec::new();
    let mut pending = String::new();
    let mut pending_chars = 0usize;
    for paragraph in paragraphs {
        for piece in split_paragraph(&paragraph, limit) {
            let piece_chars = piece.chars().count();
            if pending.is_empty() {
                pending = piece;
                pending_chars = piece_chars;
            } else if pending_chars + 2 + piece_chars <= limit {
                pending.push_str("\n\n");
                pending.push_str(&piece);
                pending_chars += 2 + piece_chars;
            } else {
                chunks.push(std::mem::take(&mut pending));
                pending = piece;
                pending_chars = piece_chars;
            }
        }
    }
    if !pending.is_empty() {
        chunks.push(pending);
    }
    chunks
}

fn push_sanitized_whitespace(out: &mut String, input: &str) {
    let mut prev_space = out.ends_with(' ');
    for ch in input.chars() {
        if matches!(ch, '\0'..='\x08' | '\x0b'..='\x0c' | '\x0e'..='\x1f' | '\x7f') {
            continue;
        }
        let ch = if ch == '\u{200b}' { ' ' } else { ch };
        if ch.is_whitespace() {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
}

fn flush_paragraph(paragraphs: &mut Vec<String>, current: &mut String) {
    let trimmed = current.trim();
    if !trimmed.is_empty() && trimmed.chars().any(char::is_alphanumeric) {
        paragraphs.push(trimmed.to_owned());
    }
    current.clear();
}

fn split_paragraph(mut remaining: &str, limit: usize) -> Vec<String> {
    let mut parts = Vec::new();
    while !remaining.is_empty() {
        let mut count = 0usize;
        let boundary = remaining.char_indices().find_map(|(idx, _)| {
            count += 1;
            (count > limit).then_some(idx)
        });
        let Some(boundary) = boundary else {
            let trimmed = remaining.trim();
            if trimmed.chars().any(char::is_alphanumeric) {
                parts.push(trimmed.to_owned());
            }
            break;
        };
        let prefix = &remaining[..boundary];
        let cut = find_sentence_cut(prefix, &remaining[boundary..])
            .or_else(|| find_clause_cut(prefix, limit))
            .or_else(|| prefix.rfind(char::is_whitespace).filter(|cut| *cut > 0))
            .unwrap_or(boundary);
        let piece = remaining[..cut].trim();
        if !piece.is_empty() && piece.chars().any(char::is_alphanumeric) {
            parts.push(piece.to_owned());
        }
        remaining = remaining[cut..].trim_start();
    }
    parts
}

fn find_sentence_cut(prefix: &str, suffix: &str) -> Option<usize> {
    let mut best = None;
    let mut iter = prefix.char_indices().peekable();
    while let Some((idx, ch)) = iter.next() {
        let is_cjk_end = matches!(ch, '。' | '！' | '？');
        let is_punct_end = matches!(ch, '.' | '!' | '?' | '…');
        if !is_cjk_end && !is_punct_end {
            continue;
        }
        let mut end = idx + ch.len_utf8();
        while let Some(&(next_idx, next_ch)) = iter.peek() {
            if matches!(
                next_ch,
                '"' | '\'' | '»' | '”' | '’' | ')' | ']' | '」' | '』' | '）'
            ) {
                end = next_idx + next_ch.len_utf8();
                iter.next();
            } else {
                break;
            }
        }
        if is_cjk_end {
            best = Some(end);
            continue;
        }
        let followed_by_ws = iter
            .peek()
            .map(|&(_, next_ch)| next_ch.is_whitespace())
            .unwrap_or_else(|| suffix.chars().next().is_none_or(char::is_whitespace));
        if followed_by_ws {
            best = Some(end);
        }
    }
    best.filter(|cut| *cut > 0)
}

fn find_clause_cut(prefix: &str, limit: usize) -> Option<usize> {
    let min_chars = limit / 3;
    let mut seen_chars = 0usize;
    let mut best = None;
    let mut iter = prefix.char_indices().peekable();
    while let Some((idx, ch)) = iter.next() {
        seen_chars += 1;
        if seen_chars < min_chars {
            continue;
        }
        let is_cjk_clause = matches!(ch, '，' | '、' | '；' | '：');
        let is_clause = matches!(ch, ';' | ':' | ',' | '—' | '–');
        if is_cjk_clause
            || (is_clause
                && iter
                    .peek()
                    .is_some_and(|&(_, next_ch)| next_ch.is_whitespace()))
        {
            best = Some(idx + ch.len_utf8());
        }
    }
    best
}

enum StripState {
    ReadHeader { buf: [u8; 10], len: usize },
    Skip(usize),
    PassThrough,
}

pub(super) struct Id3v2Stripper {
    state: StripState,
    skipped: usize,
}

impl Id3v2Stripper {
    pub(super) fn new() -> Self {
        Self {
            state: StripState::ReadHeader {
                buf: [0; 10],
                len: 0,
            },
            skipped: 0,
        }
    }

    pub(super) fn is_passthrough(&self) -> bool {
        matches!(self.state, StripState::PassThrough)
    }

    pub(super) fn feed(
        &mut self,
        mut input: &[u8],
        mut emit: impl FnMut(&[u8]) -> std::result::Result<(), String>,
    ) -> std::result::Result<(), String> {
        while !input.is_empty() {
            match &mut self.state {
                StripState::PassThrough => {
                    emit(input)?;
                    return Ok(());
                }
                StripState::Skip(remaining) => {
                    let take = (*remaining).min(input.len());
                    *remaining -= take;
                    input = &input[take..];
                    if *remaining == 0 {
                        self.state = StripState::ReadHeader {
                            buf: [0; 10],
                            len: 0,
                        };
                    }
                }
                StripState::ReadHeader { buf, len } => {
                    let need = 10 - *len;
                    let take = need.min(input.len());
                    buf[*len..*len + take].copy_from_slice(&input[..take]);
                    *len += take;
                    input = &input[take..];

                    let prefix_matches = match *len {
                        1 => buf[0] == b'I',
                        2 => buf[0] == b'I' && buf[1] == b'D',
                        _ => buf[0] == b'I' && buf[1] == b'D' && buf[2] == b'3',
                    };
                    if !prefix_matches {
                        let flushed = *buf;
                        let count = *len;
                        self.state = StripState::PassThrough;
                        emit(&flushed[..count])?;
                        continue;
                    }
                    if *len < 10 {
                        break;
                    }
                    if let Some(body_len) = parse_id3v2_body_len(buf) {
                        self.skipped = self.skipped.saturating_add(10 + body_len);
                        if self.skipped > MAX_STRIPPED_ID3_BYTES {
                            return Err("Сервис озвучки вернул некорректный аудиофайл.".into());
                        }
                        if body_len == 0 {
                            self.state = StripState::ReadHeader {
                                buf: [0; 10],
                                len: 0,
                            };
                        } else {
                            self.state = StripState::Skip(body_len);
                        }
                    } else {
                        let flushed = *buf;
                        self.state = StripState::PassThrough;
                        emit(&flushed)?;
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn finish(
        &mut self,
        mut emit: impl FnMut(&[u8]) -> std::result::Result<(), String>,
    ) -> std::result::Result<(), String> {
        if let StripState::ReadHeader { buf, len } = self.state
            && len > 0
        {
            self.state = StripState::PassThrough;
            emit(&buf[..len])?;
        }
        Ok(())
    }
}

fn parse_id3v2_body_len(header: &[u8; 10]) -> Option<usize> {
    if &header[..3] != b"ID3"
        || header[3] == 0xff
        || header[4] == 0xff
        || header[6..10].iter().any(|byte| *byte >= 0x80)
    {
        return None;
    }
    let size = ((header[6] as usize) << 21)
        | ((header[7] as usize) << 14)
        | ((header[8] as usize) << 7)
        | (header[9] as usize);
    let footer = if header[3] == 4 && (header[5] & 0x10) != 0 {
        10
    } else {
        0
    };
    Some(size + footer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id3_tag(version: u8, flags: u8, payload: &[u8]) -> Vec<u8> {
        let len = payload.len();
        let mut tag = vec![
            b'I',
            b'D',
            b'3',
            version,
            0,
            flags,
            ((len >> 21) & 0x7f) as u8,
            ((len >> 14) & 0x7f) as u8,
            ((len >> 7) & 0x7f) as u8,
            (len & 0x7f) as u8,
        ];
        tag.extend_from_slice(payload);
        if version == 4 && (flags & 0x10) != 0 {
            tag.extend_from_slice(b"3DI\x04\x00\x10\x00\x00\x00\x00");
        }
        tag
    }

    #[test]
    fn openai_chunks_preserve_multilingual_text_and_respect_sentence_bounds() {
        let text = "First English sentence. Second English sentence!\n\n***\n\nТретий русский абзац. Четвёртое предложение?\n\n日本語の最初の文。二番目の文！";
        let chunks = split_openai_chunks(text, 60);
        assert!(chunks.len() >= 2);
        assert!(chunks.iter().all(|c| c.chars().count() <= 60));
        let joined = chunks.join(" ");
        assert!(joined.contains("First English sentence."));
        assert!(joined.contains("Третий русский абзац."));
        assert!(joined.contains("日本語の最初の文。"));
        assert!(!joined.contains("***"));
    }

    #[test]
    fn openai_chunks_pack_short_paragraphs_and_hard_split_long_tokens() {
        let short = "One.\n\nTwo.\n\nThree.";
        assert_eq!(
            split_openai_chunks(short, 100),
            vec!["One.\n\nTwo.\n\nThree."]
        );

        let unbroken = "ж".repeat(25);
        let pieces = split_openai_chunks(&unbroken, 10);
        assert_eq!(pieces, vec!["ж".repeat(10), "ж".repeat(10), "ж".repeat(5)]);
    }

    #[test]
    fn id3v2_stripper_handles_stacked_tags_footers_and_byte_streaming() {
        let mp3 = b"\xff\xfb\x90\x00audio-frame-data";
        let mut data = id3_tag(3, 0, b"TIT2\x00\x00\x00\x05\x00\x00hello");
        data.extend_from_slice(&id3_tag(4, 0x10, b"extra-v24-body"));
        data.extend_from_slice(mp3);

        // Feed 1 byte at a time to test every streaming boundary.
        let mut stripper = Id3v2Stripper::new();
        let mut out = Vec::new();
        for byte in &data {
            stripper
                .feed(std::slice::from_ref(byte), |chunk| {
                    out.extend_from_slice(chunk);
                    Ok(())
                })
                .unwrap();
        }
        stripper
            .finish(|chunk| {
                out.extend_from_slice(chunk);
                Ok(())
            })
            .unwrap();
        assert_eq!(out, mp3);

        // Non-ID3 MP3 passes through unchanged even when starting with 'I' or "ID".
        for raw in [&b"\xff\xfb\x90\x00raw"[..], b"ID9not-id3", b"ID"] {
            let mut s = Id3v2Stripper::new();
            let mut collected = Vec::new();
            for byte in raw {
                s.feed(std::slice::from_ref(byte), |chunk| {
                    collected.extend_from_slice(chunk);
                    Ok(())
                })
                .unwrap();
            }
            s.finish(|chunk| {
                collected.extend_from_slice(chunk);
                Ok(())
            })
            .unwrap();
            assert_eq!(collected, raw);
        }
    }
}
