#![forbid(unsafe_code)]

//! Ordered, explicitly selected report members. Only static keys are
//! accepted. Text values use vrf_base's ASCII JSON quoting policy.

use std::fmt::{Display, Write};
use vrf_base::json::Optional;

pub(super) struct Document {
    text: String,
    depth: usize,
}

impl Document {
    pub fn new(capacity: usize) -> Self {
        let mut text = String::with_capacity(capacity);
        text.push('{');
        Self { text, depth: 1 }
    }

    fn line(&mut self) {
        self.text.push('\n');
        for _ in 0..self.depth {
            self.text.push_str("  ");
        }
    }

    pub fn key(&mut self, name: &'static str) -> &mut String {
        if !self.text.ends_with('{') {
            self.text.push(',');
        }
        self.line();
        self.text.push('"');
        self.text.push_str(name);
        self.text.push_str("\": ");
        &mut self.text
    }

    pub fn add(&mut self, name: &'static str, value: impl Display) {
        write!(self.key(name), "{value}").unwrap();
    }

    pub fn optional(&mut self, name: &'static str, value: Optional<impl Display>) {
        match value.0 {
            Some(value) => self.add(name, value),
            None => self.key(name).push_str("null"),
        }
    }

    pub fn object(&mut self, name: &'static str, body: impl FnOnce(&mut Self)) {
        self.key(name).push('{');
        self.depth += 1;
        body(self);
        self.depth -= 1;
        self.line();
        self.text.push('}');
    }

    pub fn array<T>(&mut self, name: &'static str, values: &[T], item: impl Fn(&mut String, &T)) {
        self.key(name).push('[');
        if !values.is_empty() {
            self.depth += 1;
            for (index, value) in values.iter().enumerate() {
                if index > 0 {
                    self.text.push(',');
                }
                self.line();
                item(&mut self.text, value);
            }
            self.depth -= 1;
            self.line();
        }
        self.text.push(']');
    }

    pub fn finish(mut self) -> String {
        self.text.push_str("\n}\n");
        self.text
    }
}
