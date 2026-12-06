// SPDX-License-Identifier: AGPL-3.0-or-later
//! Keep typesetting source intact in the document model. Compilation is a
//! separate operation supplied by the desktop host.
use std::borrow::Cow;

use crate::PdfError;
use crate::detect::Format;
use crate::doc::{Block, Section, SemanticDoc};

pub(crate) fn parse(data: &[u8], format: Format) -> Result<SemanticDoc, PdfError> {
    let text = std::str::from_utf8(data).map_err(|error| {
        PdfError::Unsupported(format!("{} must be UTF-8: {error}", format.label()))
    })?;
    Ok(SemanticDoc {
        sections: vec![Section {
            blocks: vec![Block::Code {
                language: Some(format.id().to_owned()),
                text: text.to_owned(),
            }],
            ..Section::default()
        }],
        ..SemanticDoc::default()
    })
}

/// Read the single source block in its original language. Export refuses
/// ambiguous documents instead of flattening other content into source.
pub fn text(document: &SemanticDoc, format: Format) -> Result<&str, PdfError> {
    if let [section] = document.sections.as_slice()
        && let [Block::Code { language, text }] = section.blocks.as_slice()
        && format.is_typesetting_source()
        && language.as_deref() == Some(format.id())
    {
        return Ok(text);
    }
    Err(PdfError::Unsupported(format!(
        "{} export requires one {} source block",
        format.label(),
        format.id()
    )))
}

/// Export exact source when present, or serialize the supported Typst markup.
pub fn export(document: &SemanticDoc, format: Format) -> Result<Cow<'_, str>, PdfError> {
    match text(document, format) {
        Ok(source) => Ok(Cow::Borrowed(source)),
        Err(_) if format == Format::Typst => crate::formats::typst::write(document).map(Cow::Owned),
        Err(why) => Err(why),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Document;

    #[test]
    fn utf8_source_round_trips_through_adf_byte_for_byte() {
        for (name, format, source) in [
            (
                "article.typ",
                Format::Typst,
                "\u{feff}= Typst λ\r\n\r\n$x^2$",
            ),
            (
                "article.tex",
                Format::Latex,
                "\\documentclass{article}\r\n% λ\r\n",
            ),
            ("blank.typ", Format::Typst, ""),
        ] {
            let document = Document::open_with_hint(source.as_bytes(), Some(name)).unwrap();
            assert_eq!(document.format(), format);
            let adf = crate::agent_ops::convert(&document, name, "adf").unwrap();
            let reopened = Document::open(&adf).unwrap();
            assert_eq!(
                crate::agent_ops::convert(&reopened, name, format.id()).unwrap(),
                source.as_bytes()
            );
        }
    }
}
