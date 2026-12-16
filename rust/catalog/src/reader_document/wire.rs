//! Serialize a previously validated FB2 without keeping a second copy of its
//! body. Adjacent Text/GeneralRef events form one node, just like parse_document.
use super::*;
use serde::ser::{Error as _, SerializeSeq};
use std::cell::RefCell;
use std::fs::File;

pub(super) struct Stream(pub(super) std::sync::Arc<card::Stage>);

enum Token {
    Open(Element),
    Empty(Element),
    Text(u8, String),
    End,
}
struct Tokens {
    reader: Reader<BufReader<File>>,
    buf: Vec<u8>,
    pending: Option<Token>,
    depth: usize,
}
impl Tokens {
    fn next(&mut self) -> Result<Token> {
        if let Some(t) = self.pending.take() {
            return Ok(t);
        }
        let mut text = String::new();
        loop {
            self.buf.clear();
            let event = self.reader.read_event_into(&mut self.buf)?;
            let empty = matches!(event, Event::Empty(_));
            let token = match event {
                Event::Text(s) => {
                    text.push_str(s.as_ref());
                    continue;
                }
                Event::GeneralRef(s) => {
                    text.push('&');
                    text.push_str(s.as_ref());
                    text.push(';');
                    continue;
                }
                Event::Start(s) | Event::Empty(s) => {
                    let element = Element::from_start(&s)?;
                    if self.depth == 1 && element.name == "binary" {
                        if !empty {
                            let name = s.name().as_ref().to_owned();
                            self.buf.clear();
                            self.reader
                                .read_to_end_into(quick_xml::name::QName(&name), &mut self.buf)?;
                        }
                        None
                    } else if empty {
                        Some(Token::Empty(element))
                    } else {
                        if self.depth >= 128 {
                            return Err(Failure::Limit.into());
                        }
                        self.depth += 1;
                        Some(Token::Open(element))
                    }
                }
                Event::End(_) => {
                    self.depth = self.depth.checked_sub(1).ok_or(Failure::Unsupported)?;
                    Some(Token::End)
                }
                Event::CData(s) if self.depth > 0 => Some(Token::Text(3, s.as_ref().into())),
                Event::Comment(s) if self.depth > 0 => Some(Token::Text(4, s.as_ref().into())),
                Event::Eof => return Err(Failure::Unsupported.into()),
                _ => None,
            };
            if !text.trim_matches(js_space).is_empty() {
                self.pending = token;
                return Ok(Token::Text(2, text));
            }
            text.clear();
            if let Some(t) = token {
                return Ok(t);
            }
        }
    }
}

struct ChildrenStream<'a>(&'a RefCell<Tokens>);
struct ChildStream<'a>(&'a RefCell<Tokens>, &'a Token);
impl Serialize for ChildStream<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        match self.1 {
            Token::Open(e) => {
                let attrs = (!e.attributes.is_empty()).then_some(&e.attributes);
                (1, &e.name, attrs, ChildrenStream(self.0)).serialize(s)
            }
            Token::Empty(e) => e.serialize(s),
            Token::Text(kind, text) => (kind, text).serialize(s),
            Token::End => Err(S::Error::custom("unexpected end of FB2")),
        }
    }
}
impl Serialize for ChildrenStream<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        let mut token = self.0.borrow_mut().next().map_err(S::Error::custom)?;
        if matches!(token, Token::End) {
            return s.serialize_none();
        }
        let mut seq = s.serialize_seq(None)?;
        loop {
            seq.serialize_element(&ChildStream(self.0, &token))?;
            token = self.0.borrow_mut().next().map_err(S::Error::custom)?;
            if matches!(token, Token::End) {
                break;
            }
        }
        seq.end()
    }
}
impl Serialize for Stream {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        let file = File::open(self.0.path().join("book")).map_err(S::Error::custom)?;
        let mut tokens = Tokens {
            reader: Reader::from_reader(BufReader::with_capacity(64 * 1024, file)),
            buf: Vec::new(),
            pending: None,
            depth: 0,
        };
        let root = tokens.next().map_err(S::Error::custom)?;
        let tokens = RefCell::new(tokens);
        [ChildStream(&tokens, &root)].serialize(s)
    }
}
