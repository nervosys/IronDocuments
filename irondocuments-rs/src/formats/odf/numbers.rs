// SPDX-License-Identifier: AGPL-3.0-or-later
use crate::xml::{Event, Reader, ns};
use std::collections::{HashMap, HashSet};
const NUMBER: &str = "urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0";
pub fn decimals(code: &str) -> Option<usize> {
    if code == "0" {
        Some(0)
    } else {
        code.strip_prefix("0.")
            .filter(|s| !s.is_empty() && s.len() <= 6 && s.bytes().all(|b| b == b'0'))
            .map(str::len)
    }
}
/// A cell style as the catalog keeps it.
struct CellStyle {
    parent: Option<String>,
    data: Option<String>,
    /// Carries nothing but name, family, parent and data style. Any other formatting
    /// would change how a value reads, so such a style is refused where it is used.
    supported: bool,
}

/// The number formats of one workbook. A data style maps to `None` when it is not
/// supported, and to `Some(None)` when it changes nothing about the stored value
/// (a boolean style), so that refusal stays distinct from carrying no format.
#[derive(Default)]
pub struct Catalog {
    overflow: bool,
    formats: HashMap<String, Option<Option<String>>>,
    styles: HashMap<String, CellStyle>,
}
impl Catalog {
    pub fn read(&mut self, bytes: &[u8]) {
        let mut reader = Reader::new(bytes);
        let mut active: Option<String> = None;
        let mut code = None;
        let mut valid = true;
        let mut count = 0;
        let mut boolean = false;
        while let Some(event) = reader.read_event() {
            if self.formats.len() > 4096 || self.styles.len() > 4096 {
                self.overflow = true;
                return;
            }
            match event {
                Event::Start(e) if e.is(NUMBER, "number-style") => {
                    active = e.attr_local("name").map(str::to_string);
                    code = None;
                    valid = e.attrs.iter().all(|(k, _)| {
                        k.starts_with("xmlns") || k.rsplit(':').next() == Some("name")
                    });
                    count = 0;
                    boolean = false;
                }
                // A boolean style says how TRUE and FALSE display. The stored boolean
                // is the same either way, so for reading purposes the style is plain.
                Event::Start(e) if e.is(NUMBER, "boolean-style") => {
                    active = e.attr_local("name").map(str::to_string);
                    code = None;
                    valid = e.attrs.iter().all(|(k, _)| {
                        k.starts_with("xmlns") || k.rsplit(':').next() == Some("name")
                    });
                    count = 0;
                    boolean = true;
                }
                Event::Start(e) if active.is_some() && boolean => {
                    count += 1;
                    valid &= e.is(NUMBER, "boolean")
                        && e.attrs.iter().all(|(k, _)| k.starts_with("xmlns"));
                }
                Event::Start(e) if active.is_some() => {
                    count += 1;
                    if !e.is(NUMBER, "number") {
                        valid = false;
                        continue;
                    }
                    let d = e
                        .attr_local("decimal-places")
                        .unwrap_or("0")
                        .parse::<usize>()
                        .ok();
                    valid &= e.attr_local("min-integer-digits").unwrap_or("1") == "1"
                        && e.attr_local("grouping").unwrap_or("false") == "false"
                        && e.attrs.iter().all(|(k, _)| {
                            k.starts_with("xmlns")
                                || matches!(
                                    k.rsplit(':').next(),
                                    Some("decimal-places" | "min-integer-digits" | "grouping")
                                )
                        });
                    code = d.filter(|d| *d <= 6).map(|d| {
                        if d == 0 {
                            "0".into()
                        } else {
                            format!("0.{}", "0".repeat(d))
                        }
                    });
                }
                Event::End(name)
                    if matches!(
                        name.rsplit(':').next(),
                        Some("number-style" | "boolean-style")
                    ) =>
                {
                    if let Some(name) = active.take() {
                        let format = if !valid || count != 1 {
                            None
                        } else if boolean {
                            Some(None)
                        } else {
                            code.take().map(Some)
                        };
                        self.formats.insert(name, format);
                    }
                }
                Event::Start(e)
                    if e.is(ns::ODF_STYLE, "style")
                        && e.attr_local("family") == Some("table-cell") =>
                {
                    if let Some(name) = e.attr_local("name") {
                        let supported = e.self_closing
                            && e.attrs.iter().all(|(k, _)| {
                                k.starts_with("xmlns")
                                    || matches!(
                                        k.rsplit(':').next(),
                                        Some(
                                            "name"
                                                | "family"
                                                | "parent-style-name"
                                                | "data-style-name"
                                        )
                                    )
                            });
                        self.styles.insert(
                            name.into(),
                            CellStyle {
                                parent: e.attr_local("parent-style-name").map(str::to_string),
                                data: e.attr_local("data-style-name").map(str::to_string),
                                supported,
                            },
                        );
                    }
                }
                _ => {}
            }
        }
    }
    /// The number format of a cell style, following its parents.
    ///
    /// `Some(None)` is a style that carries no number format, `Some(Some(code))` one
    /// that does, and `None` a style that is unknown, carries other formatting, or
    /// has a format the reader does not express.
    pub fn resolve(&self, name: &str) -> Option<Option<String>> {
        if self.overflow {
            return None;
        }
        let mut data = None;
        let mut current = Some(name);
        let mut seen = HashSet::new();
        while let Some(style_name) = current {
            if !seen.insert(style_name) || seen.len() > 64 {
                return None;
            }
            let style = self.styles.get(style_name)?;
            if !style.supported {
                return None;
            }
            // The nearest data style wins, as it does for inherited formatting.
            if data.is_none() {
                data = style.data.as_deref();
            }
            current = style.parent.as_deref();
        }
        match data {
            None => Some(None),
            Some(data) => self.formats.get(data)?.clone(),
        }
    }
}
