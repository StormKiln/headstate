//! On-demand home folder scan: where disk space goes beyond what the
//! inventory already measures. Read-only; it removes nothing.
pub mod controller;
pub mod identity;
pub mod model;
pub mod reconcile;
pub mod rules;
pub mod store;
pub mod walk;

#[cfg(test)]
mod tests_controller;
#[cfg(test)]
mod tests_identity;
#[cfg(test)]
mod tests_reconcile;
#[cfg(test)]
mod tests_rules;
#[cfg(test)]
mod tests_store;
#[cfg(test)]
mod tests_walk;
