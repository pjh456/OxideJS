//! session 级 mark-sweep GC：本体在 oxide_heap（[`SessionGc`] / [`GcDriver`]），
//! 本模块再导出收集器并承载测试（`Vm` 即具体驱动）。

#[cfg(test)]
use crate::vm::Vm;
#[cfg(test)]
use crate::PropOps;
pub use oxide_heap::session_gc::*;
#[cfg(test)]
use oxide_types::object::{Cell, JsString};
#[cfg(test)]
use rustc_hash::FxBuildHasher;
#[cfg(test)]
use std::collections::HashSet;

#[cfg(test)]
mod tests;
