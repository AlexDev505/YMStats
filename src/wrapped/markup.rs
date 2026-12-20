use std::cell::RefCell;

use anyhow::{Result, bail};
use html5ever::tokenizer::{BufferQueue, Token, TokenSink, TokenSinkResult, Tokenizer};

#[derive(Default)]
struct Fragment {
    text: RefCell<String>,
    error: RefCell<Option<String>>,
}

impl TokenSink for Fragment {
    type Handle = ();

    fn process_token(&self, token: Token, line: u64) -> TokenSinkResult<()> {
        if self.error.borrow().is_some() {
            return TokenSinkResult::Continue;
        }
        let error = match token {
            Token::TagToken(tag) => {
                self.text.borrow_mut().push(' ');
                let name: &str = &tag.name;
                if !matches!(
                    name,
                    "article"
                        | "aside"
                        | "b"
                        | "br"
                        | "dd"
                        | "div"
                        | "dl"
                        | "dt"
                        | "em"
                        | "figcaption"
                        | "figure"
                        | "footer"
                        | "h1"
                        | "h2"
                        | "h3"
                        | "h4"
                        | "h5"
                        | "h6"
                        | "header"
                        | "hr"
                        | "i"
                        | "img"
                        | "li"
                        | "ol"
                        | "p"
                        | "section"
                        | "small"
                        | "span"
                        | "strong"
                        | "ul"
                ) {
                    Some(format!("Тег <{name}> недоступен в постере"))
                } else {
                    tag.attrs.iter().find_map(|attr| {
                        let key: &str = &attr.name.local;
                        (!allowed_attribute(name, key, &attr.value))
                            .then(|| format!("Атрибут {key} недоступен у <{name}>"))
                    })
                }
            }
            Token::CharacterTokens(text) => {
                self.text.borrow_mut().push_str(&text);
                None
            }
            Token::CommentToken(_) => {
                self.text.borrow_mut().push(' ');
                None
            }
            Token::ParseError(_) | Token::DoctypeToken(_) | Token::NullCharacterToken => {
                Some("Некорректный HTML-фрагмент".into())
            }
            Token::EOFToken => None,
        };
        if let Some(error) = error {
            *self.error.borrow_mut() = Some(format!("{error} (строка {line})"));
        }
        TokenSinkResult::Continue
    }
}

fn allowed_attribute(tag: &str, name: &str, value: &str) -> bool {
    if matches!(
        name,
        "class" | "id" | "style" | "title" | "lang" | "dir" | "role" | "hidden"
    ) || name.starts_with("aria-")
        || name.starts_with("data-")
    {
        return true;
    }
    tag == "img"
        && match name {
            "alt" | "width" | "height" | "decoding" | "loading" => true,
            "src" => value.split_once(";base64,").is_some_and(|(mime, data)| {
                matches!(
                    mime,
                    "data:image/png"
                        | "data:image/jpeg"
                        | "data:image/webp"
                        | "data:image/gif"
                        | "data:image/avif"
                ) && !data.is_empty()
            }),
            _ => false,
        }
}

/// Validate the same tokens the browser reads. Return the text outside tags and
/// comments so a required section cannot be hidden in an attribute or comment.
pub(super) fn fragment_text(html: &str) -> Result<String> {
    let input = BufferQueue::default();
    input.push_back(html.into());
    let tokenizer = Tokenizer::new(Fragment::default(), Default::default());
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    if let Some(error) = tokenizer.sink.error.into_inner() {
        bail!("{error}");
    }
    Ok(tokenizer.sink.text.into_inner())
}
