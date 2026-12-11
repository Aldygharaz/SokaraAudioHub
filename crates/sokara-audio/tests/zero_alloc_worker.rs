//! Integration test validating zero heap allocation in the audio processing loop (Task A-T4 / BUG-N06).
//!
//! Uses a global counting allocator to ensure that running rate conversion, frame accumulation,
//! and DSP pipeline processing for 10 seconds of synthetic audio performs 0 heap allocations
//! once initialization is complete.
//!
//! v26: tracking is PER THREAD. The old global flag also counted allocations made by the test
//! harness / other test threads during the measurement window, which made this test fail
//! randomly (~1 in 12 parallel runs) even though the audio loop itself never allocates.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct CountingAllocator;

thread_local! {
    // const-initialised, no destructor: reading it never allocates (safe inside the allocator)
    static TRACK_ALLOC: Cell<bool> = const { Cell::new(false) };
    static ALLOC_COUNT: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if TRACK_ALLOC.with(|t| t.get()) {
            ALLOC_COUNT.with(|c| c.set(c.get() + 1));
        }
        System.alloc(layout)
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // a Vec growing inside the loop is an allocation too
        if TRACK_ALLOC.with(|t| t.get()) {
            ALLOC_COUNT.with(|c| c.set(c.get() + 1));
        }
        System.realloc(ptr, layout, new_size)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout);
    }
}

#[global_allocator]
static A: CountingAllocator = CountingAllocator;

use sokara_audio::format::{downmix_to_mono, AudioRateConverter, FrameAccumulator};
use sokara_core::{DspPipeline, FRAME_SIZE};

fn test_zero_alloc_pipeline(from_rate: u32, to_rate: u32) {
    // 1. Warm-up and pre-allocation stage
    let mut in_conv = if from_rate == 48000 {
        AudioRateConverter::new(48000, 48000).unwrap()
    } else {
        AudioRateConverter::to_48k(from_rate).unwrap()
    };

    let mut out_conv = if to_rate == 48000 {
        AudioRateConverter::from_48k_with_drift(48000).unwrap()
    } else {
        AudioRateConverter::from_48k_with_drift(to_rate).unwrap()
    };

    let mut pipeline = DspPipeline::default();
    let mut acc = FrameAccumulator::new();

    let mut raw_chunk: Vec<f32> = Vec::with_capacity(4096);
    let mut mono_chunk: Vec<f32> = Vec::with_capacity(4096);
    let mut resampled_48k: Vec<f32> = Vec::with_capacity(4096);
    let mut resampled_out: Vec<f32> = Vec::with_capacity(4096);
    let mut dsp_frame = [0.0f32; FRAME_SIZE];

    // Prime buffers with 5 warm-up iterations
    let synthetic_input_chunk = vec![0.123f32; (from_rate as usize / 100) * 2]; // ~10 ms stereo chunk
    for _ in 0..5 {
        raw_chunk.clear();
        raw_chunk.extend_from_slice(&synthetic_input_chunk);
        downmix_to_mono(&raw_chunk, 2, &mut mono_chunk);
        resampled_48k.clear();
        in_conv.process(&mono_chunk, &mut resampled_48k);
        acc.push(&resampled_48k);
        while acc.pop_frame(&mut dsp_frame) {
            pipeline.process_frame(&mut dsp_frame);
            resampled_out.clear();
            out_conv.process(&dsp_frame, &mut resampled_out);
        }
    }

    // 2. Begin strict zero-allocation measurement for 10 seconds of simulated audio
    // 10 seconds = 1000 chunks of 10 ms each
    ALLOC_COUNT.with(|c| c.set(0));
    TRACK_ALLOC.with(|t| t.set(true));

    for _ in 0..1000 {
        raw_chunk.clear();
        raw_chunk.extend_from_slice(&synthetic_input_chunk);
        downmix_to_mono(&raw_chunk, 2, &mut mono_chunk);
        resampled_48k.clear();
        in_conv.process(&mono_chunk, &mut resampled_48k);
        acc.push(&resampled_48k);

        while acc.pop_frame(&mut dsp_frame) {
            pipeline.process_frame(&mut dsp_frame);
            resampled_out.clear();
            out_conv.process(&dsp_frame, &mut resampled_out);
        }
    }

    TRACK_ALLOC.with(|t| t.set(false));
    let allocs = ALLOC_COUNT.with(|c| c.get());

    assert_eq!(
        allocs, 0,
        "Failed zero-alloc invariant for {}k -> {}k: performed {} heap allocations in 10s audio loop",
        from_rate / 1000,
        to_rate / 1000,
        allocs
    );
}

#[test]
fn test_zero_alloc_48k_to_48k() {
    test_zero_alloc_pipeline(48000, 48000);
}

#[test]
fn test_zero_alloc_44k_to_48k() {
    test_zero_alloc_pipeline(44100, 48000);
}

#[test]
fn test_zero_alloc_48k_to_44k() {
    test_zero_alloc_pipeline(48000, 44100);
}
