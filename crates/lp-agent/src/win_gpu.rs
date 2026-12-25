//! The GPU usage counters (PDH "GPU Engine", percent per engine and process) for the automatic
//! quality (`autoquality.rs`). Readable by normal users, unlike ETW.
#![allow(unsafe_code)]

use windows::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhOpenQueryW,
};
use windows::core::w;

pub struct GpuCounters {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
}

impl GpuCounters {
    pub fn open() -> Result<Self, String> {
        let mut query = PDH_HQUERY::default();
        let mut counter = PDH_HCOUNTER::default();
        // SAFETY: out-pointers to locals; the query is closed in Drop.
        unsafe {
            let r = PdhOpenQueryW(None, 0, &mut query);
            if r != 0 {
                return Err(format!("PdhOpenQuery {r:#x}"));
            }
            let r = PdhAddEnglishCounterW(
                query,
                w!("\\GPU Engine(*)\\Utilization Percentage"),
                0,
                &mut counter,
            );
            if r != 0 {
                let _ = PdhCloseQuery(query);
                return Err(format!("no GPU Engine counters (PDH {r:#x})"));
            }
            // rate counters need a first reading
            let _ = PdhCollectQueryData(query);
        }
        Ok(Self { query, counter })
    }

    /// (instance name, percent) since the previous call; `None` if there is no value yet.
    pub fn read(&mut self) -> Option<Vec<(String, f64)>> {
        // SAFETY: the buffer is u64-aligned and `size` bytes long as PDH asks; names point into it.
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            let (mut size, mut count) = (0u32, 0u32);
            let r = PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut size,
                &mut count,
                None,
            );
            if r != PDH_MORE_DATA || size == 0 {
                return None;
            }
            let mut buf = vec![0u64; (size as usize).div_ceil(8)];
            let items = buf.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            let r = PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut size,
                &mut count,
                Some(items),
            );
            if r != 0 {
                return None;
            }
            let mut out = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                let it = &*items.add(i);
                if it.FmtValue.CStatus != 0 {
                    continue;
                }
                let name = it.szName.to_string().unwrap_or_default();
                out.push((name, it.FmtValue.Anonymous.doubleValue));
            }
            Some(out)
        }
    }
}

impl Drop for GpuCounters {
    fn drop(&mut self) {
        // SAFETY: the query was opened by `open`.
        unsafe {
            let _ = PdhCloseQuery(self.query);
        }
    }
}

// SAFETY: PDH handles are plain ids; they are used by one thread at a time (behind a Mutex).
unsafe impl Send for GpuCounters {}
