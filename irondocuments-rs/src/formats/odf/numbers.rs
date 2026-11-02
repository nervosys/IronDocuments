// SPDX-License-Identifier: AGPL-3.0-or-later
use crate::xml::{Event, Reader, ns};
use std::collections::HashMap;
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
#[derive(Default)]
pub struct Catalog {
    overflow: bool,
    formats: HashMap<String, Option<String>>,
    styles: HashMap<String, Option<String>>,
}
impl Catalog {
    pub fn read(&mut self, bytes: &[u8]) {
        let mut reader = Reader::new(bytes);
        let mut active: Option<String> = None;
        let mut code = None;
        let mut valid = true;
        let mut count = 0;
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
                Event::End(name) if name.rsplit(':').next() == Some("number-style") => {
                    if let Some(name) = active.take() {
                        self.formats.insert(
                            name,
                            if valid && count == 1 {
                                code.take()
                            } else {
                                None
                            },
                        );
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
                                        Some("name" | "family" | "data-style-name")
                                    )
                            });
                        self.styles.insert(
                            name.into(),
                            if supported {
                                e.attr_local("data-style-name").map(str::to_string)
                            } else {
                                None
                            },
                        );
                    }
                }
                _ => {}
            }
        }
    }
    pub fn resolve(&self, name: &str) -> Option<String> {
        if self.overflow {
            return None;
        }
        self.styles
            .get(name)?
            .as_ref()
            .and_then(|name| self.formats.get(name)?.clone())
    }
}
