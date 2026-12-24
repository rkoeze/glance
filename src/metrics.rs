//! Optional instrumentation for single-request benchmarks. Not built into normal releases.
use serde::Serialize;
use stats_alloc::{INSTRUMENTED_SYSTEM, StatsAlloc};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

#[global_allocator]
static ALLOCATOR: &StatsAlloc<std::alloc::System> = &INSTRUMENTED_SYSTEM;
static DECODES: AtomicUsize = AtomicUsize::new(0);
static ENCODE_ATTEMPTS: AtomicUsize = AtomicUsize::new(0);
static COPIED: AtomicUsize = AtomicUsize::new(0);
static SOURCE_RASTERS: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn source_raster() {
    SOURCE_RASTERS.fetch_add(1, Relaxed);
}
pub(crate) fn decode() {
    DECODES.fetch_add(1, Relaxed);
}
pub(crate) fn encode() {
    ENCODE_ATTEMPTS.fetch_add(1, Relaxed);
}
pub(crate) fn copied(n: usize) {
    COPIED.fetch_add(n, Relaxed);
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Counts {
    pub allocations: usize,
    pub allocated_bytes: usize,
    pub source_rasters: usize,
    pub decodes: usize,
    pub encode_attempts: usize,
    pub copied_bytes: usize,
}

pub fn counts() -> Counts {
    let stats = ALLOCATOR.stats();
    Counts {
        allocations: stats.allocations + stats.reallocations,
        allocated_bytes: stats.bytes_allocated,
        source_rasters: SOURCE_RASTERS.load(Relaxed),
        decodes: DECODES.load(Relaxed),
        encode_attempts: ENCODE_ATTEMPTS.load(Relaxed),
        copied_bytes: COPIED.load(Relaxed),
    }
}
