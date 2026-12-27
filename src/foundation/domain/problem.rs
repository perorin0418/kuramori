//! 利用者に示す誤り。原因と、次の操作を必ず組にする。

use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub cause: String,
    pub next: String,
}

impl Problem {
    pub fn new(cause: impl Into<String>, next: impl Into<String>) -> Self {
        Self { cause: cause.into(), next: next.into() }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.next.is_empty() { write!(f, "{}", self.cause) } else { write!(f, "{} {}", self.cause, self.next) }
    }
}

impl std::error::Error for Problem {}

pub type Outcome<T> = Result<T, Problem>;
