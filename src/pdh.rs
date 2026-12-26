//! Windows performance counters (by their English names, so they work on every display language).
use std::ptr::{null, null_mut};

use windows_sys::Win32::System::Performance::*;

use crate::win;

pub struct Query(PDH_HQUERY);

impl Query {
    pub fn open() -> Option<Query> {
        let mut q: PDH_HQUERY = null_mut();
        (unsafe { PdhOpenQueryW(null(), 0, &mut q) } == 0).then_some(Query(q))
    }
    pub fn add(&self, path: &str) -> Option<PDH_HCOUNTER> {
        let p = win::wide(path);
        let mut c: PDH_HCOUNTER = null_mut();
        (unsafe { PdhAddEnglishCounterW(self.0, p.as_ptr(), 0, &mut c) } == 0).then_some(c)
    }
    pub fn collect(&self) -> bool {
        unsafe { PdhCollectQueryData(self.0) == 0 }
    }
    /// The counter's value, not capped at 100 (CPU speed goes above base clock when boosting).
    pub fn value(&self, c: PDH_HCOUNTER) -> Option<f64> {
        unsafe {
            let mut v: PDH_FMT_COUNTERVALUE = std::mem::zeroed();
            (PdhGetFormattedCounterValue(c, PDH_FMT_DOUBLE | 0x8000, null_mut(), &mut v) == 0).then(|| v.Anonymous.doubleValue)
        }
    }
    /// (instance name, value) of a wildcard counter.
    pub fn array(&self, c: PDH_HCOUNTER) -> Vec<(String, f64)> {
        unsafe {
            let (mut size, mut count) = (0u32, 0u32);
            PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut count, null_mut());
            if size == 0 {
                return Vec::new();
            }
            let mut buf = vec![0u64; size as usize / 8 + 1];
            let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut count, items) != 0 {
                return Vec::new();
            }
            std::slice::from_raw_parts(items, count as usize)
                .iter()
                .filter(|i| i.FmtValue.CStatus <= 1)
                .map(|i| (win::pw(i.szName), i.FmtValue.Anonymous.doubleValue))
                .collect()
        }
    }
}

impl Drop for Query {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.0) };
    }
}
