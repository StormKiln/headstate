//! On-demand home folder scan: where disk space goes beyond what the
//! inventory already measures. Read-only; it removes nothing.
pub mod model;
pub mod rules;

#[cfg(test)]
mod tests_rules;
