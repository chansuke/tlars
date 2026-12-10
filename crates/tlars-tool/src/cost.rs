//! The handle by which evaluation, lazy values and values name a node of the coverage
//! `CostModel` (`tlc2.tool.coverage`), and the cell a value keeps it in. The model itself is
//! [`crate::coverage`]; this half sits at the bottom so that values can hold a handle.

use std::sync::atomic::{AtomicU32, Ordering};

/// A node of the `CostModel`, or `CostModel.DO_NOT_RECORD`, which counts nothing and whose
/// every child is itself. Without `-coverage` every handle is `DO_NOT_RECORD`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct CmId(u32);

impl CmId {
    pub const DO_NOT_RECORD: CmId = CmId(u32::MAX);

    pub(crate) fn new(index: usize) -> CmId {
        CmId(index as u32)
    }
    /// `None` for `DO_NOT_RECORD`.
    pub(crate) fn index(self) -> Option<usize> {
        if self == CmId::DO_NOT_RECORD { None } else { Some(self.0 as usize) }
    }
}

/// `Value.cm`, which TLC's value constructors take from the expression that built the value
/// and which an enumeration of the value counts into. Set once after construction, as
/// `Source` is, so that the many constructors need not take it.
pub(crate) struct CmCell(AtomicU32);

impl CmCell {
    pub(crate) fn none() -> CmCell {
        CmCell(AtomicU32::new(u32::MAX))
    }
    pub(crate) fn of(cm: CmId) -> CmCell {
        CmCell(AtomicU32::new(cm.0))
    }
    pub(crate) fn get(&self) -> CmId {
        CmId(self.0.load(Ordering::Relaxed))
    }
    pub(crate) fn set(&self, cm: CmId) {
        self.0.store(cm.0, Ordering::Relaxed);
    }
}

impl Clone for CmCell {
    fn clone(&self) -> CmCell {
        CmCell::of(self.get())
    }
}
